//! Fan management (Stage 5): FanControl integration + hysteresis fan curve engine.
//! - Source: max(CPU temp, GPU temp).
//! - Default curve: 50°C -> 40%, 65°C -> 70%, 75°C -> 100%.
//! - AIO/Water pump: 100% always.
//! - Ramp-down hysteresis prevents audible fan oscillation.
//! - Sensor loss -> immediate fallback to BIOS Auto control.
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct CurvePoint {
    pub temp_c: f64,
    pub duty_pct: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FanCurve {
    pub points: Vec<CurvePoint>,
    /// Degrees Celsius the temperature must fall below the last peak before duty ramps down.
    pub hysteresis_c: f64,
    /// Pump speed is always locked to 100% for cooling safety.
    pub pump_pct: u8,
}

impl Default for FanCurve {
    fn default() -> Self {
        Self {
            points: vec![
                CurvePoint { temp_c: 50.0, duty_pct: 40 },
                CurvePoint { temp_c: 65.0, duty_pct: 70 },
                CurvePoint { temp_c: 75.0, duty_pct: 100 },
            ],
            hysteresis_c: 4.0,
            pump_pct: 100,
        }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub enum FanTarget {
    /// Sensor read failed or unavailable: hand control back to BIOS.
    BiosAuto,
    /// Target case/radiator fan duty (%) and pump duty (always 100%).
    Duty { fan_pct: u8, pump_pct: u8 },
}

#[derive(Default, Clone, Debug)]
pub struct FanController {
    curve: FanCurve,
    last_duty: Option<u8>,
    last_effective_temp: Option<f64>,
}

impl FanController {
    pub fn new(curve: FanCurve) -> Self {
        Self { curve, last_duty: None, last_effective_temp: None }
    }

    pub fn reset(&mut self) {
        self.last_duty = None;
        self.last_effective_temp = None;
    }

    /// Evaluates the fan curve using `max(cpu_temp_c, gpu_temp_c)` with ramp-down hysteresis.
    /// Returns `BiosAuto` if neither temperature sensor is readable.
    pub fn evaluate(&mut self, cpu_temp_c: Option<f64>, gpu_temp_c: Option<f64>) -> FanTarget {
        let source = match (cpu_temp_c, gpu_temp_c) {
            (Some(c), Some(g)) => c.max(g),
            (Some(c), None) => c,
            (None, Some(g)) => g,
            (None, None) => {
                self.reset();
                return FanTarget::BiosAuto;
            }
        };

        let raw = interpolate(&self.curve.points, source);
        let duty = match (self.last_duty, self.last_effective_temp) {
            (Some(prev_duty), Some(prev_temp)) if raw < prev_duty => {
                // Ramp-down hysteresis: hold previous fan speed until temp drops by `hysteresis_c`.
                if prev_temp - source < self.curve.hysteresis_c {
                    prev_duty
                } else {
                    self.last_effective_temp = Some(source);
                    raw
                }
            }
            _ => {
                self.last_effective_temp = Some(source);
                raw
            }
        };
        self.last_duty = Some(duty);
        FanTarget::Duty {
            fan_pct: duty,
            // Safety rule: pump is ALWAYS 100%.
            pump_pct: 100,
        }
    }
}

fn interpolate(points: &[CurvePoint], temp_c: f64) -> u8 {
    if points.is_empty() {
        return 100;
    }
    if temp_c <= points[0].temp_c {
        return points[0].duty_pct;
    }
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        if temp_c <= b.temp_c {
            let span = (b.temp_c - a.temp_c).max(0.001);
            let frac = (temp_c - a.temp_c) / span;
            let val = (a.duty_pct as f64) + frac * ((b.duty_pct as f64) - (a.duty_pct as f64));
            return val.round().clamp(0.0, 100.0) as u8;
        }
    }
    points.last().map_or(100, |p| p.duty_pct)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SavedFan {
    pub fancontrol_restore_config: Option<String>,
}

/// Locates FanControl.exe in common install folders.
pub fn find_fancontrol() -> Option<PathBuf> {
    let mut candidates = vec![PathBuf::from(r"C:\FanControl\FanControl.exe")];
    for env_var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(env_var) {
            candidates.push(PathBuf::from(&base).join(r"FanControl\FanControl.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Switches FanControl to a named configuration file (e.g. "Gaming.json").
pub fn apply_fancontrol(exe: &Path, config: &str) -> Res<()> {
    if !exe.is_file() {
        return Err("FanControl executable not found".into());
    }
    if config.trim().is_empty() {
        return Err("empty FanControl config name".into());
    }
    Command::new(exe)
        .args(["-c", config])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("FanControl launch failed: {e}"))?;
    Ok(())
}

pub fn restore(saved: &SavedFan) -> Res<()> {
    if let Some(cfg) = &saved.fancontrol_restore_config {
        if let Some(exe) = find_fancontrol() {
            apply_fancontrol(&exe, cfg)?;
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeaderRole {
    /// Default for all motherboard headers: NEVER touched by Hush (stays on BIOS Auto).
    #[default]
    Unassigned,
    CaseFan,
    RadiatorFan,
    /// AIO / water pump: locked strictly to BIOS Auto or 100% — NEVER lowered.
    Pump,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PumpMode {
    #[default]
    BiosAuto,
    Full100,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct HeaderConfig {
    pub id: String,
    pub label: String,
    pub role: HeaderRole,
    pub pump_mode: PumpMode,
    /// Safe minimum duty (%) for case/radiator fans (hard-clamped to >= 30%).
    pub min_duty_pct: u8,
}

impl Default for HeaderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            role: HeaderRole::Unassigned,
            pump_mode: PumpMode::BiosAuto,
            min_duty_pct: 35,
        }
    }
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderTarget {
    BiosAuto,
    Duty(u8),
}

pub const SAFE_CASE_FAN_MIN_PCT: u8 = 30;
pub const SAFE_RAD_FAN_MIN_PCT: u8 = 35;

/// Computes the safe target for a single motherboard header, enforcing all safety invariants:
/// - `Unassigned` -> ALWAYS `BiosAuto` (never touched).
/// - `Pump` -> ALWAYS `BiosAuto` or `Duty(100)` (NEVER lowered below 100%).
/// - `CaseFan`/`RadiatorFan` -> `max(CPU, GPU)` with hysteresis and safe floor; `BiosAuto` on sensor loss.
pub fn safe_target_for_header(
    cfg: &HeaderConfig,
    ctrl: &mut FanController,
    cpu_temp_c: Option<f64>,
    gpu_temp_c: Option<f64>,
) -> HeaderTarget {
    match cfg.role {
        HeaderRole::Unassigned => HeaderTarget::BiosAuto,
        HeaderRole::Pump => match cfg.pump_mode {
            PumpMode::BiosAuto => HeaderTarget::BiosAuto,
            PumpMode::Full100 => HeaderTarget::Duty(100),
        },
        HeaderRole::CaseFan | HeaderRole::RadiatorFan => {
            let floor = match cfg.role {
                HeaderRole::RadiatorFan => cfg.min_duty_pct.max(SAFE_RAD_FAN_MIN_PCT),
                _ => cfg.min_duty_pct.max(SAFE_CASE_FAN_MIN_PCT),
            };
            match ctrl.evaluate(cpu_temp_c, gpu_temp_c) {
                FanTarget::BiosAuto => HeaderTarget::BiosAuto,
                FanTarget::Duty { fan_pct, .. } => HeaderTarget::Duty(fan_pct.max(floor).min(100)),
            }
        }
    }
}

fn headers_file() -> Res<PathBuf> {
    Ok(state()?.join("fan_headers.json"))
}

pub fn default_headers() -> Vec<HeaderConfig> {
    (1..=5)
        .map(|i| HeaderConfig {
            id: format!("fan_{i}"),
            label: format!("منفذ اللوحة #{i}"),
            role: HeaderRole::Unassigned,
            pump_mode: PumpMode::BiosAuto,
            min_duty_pct: 35,
        })
        .collect()
}

pub fn load_headers() -> Vec<HeaderConfig> {
    let saved: Vec<HeaderConfig> = headers_file().and_then(|f| load_json(&f)).unwrap_or_default();
    if saved.is_empty() {
        default_headers()
    } else {
        saved
    }
}

pub fn save_headers(mut list: Vec<HeaderConfig>) -> Res<()> {
    for h in &mut list {
        if h.role == HeaderRole::Pump {
            h.min_duty_pct = 100;
        } else {
            h.min_duty_pct = h.min_duty_pct.clamp(SAFE_CASE_FAN_MIN_PCT, 100);
        }
    }
    let _l = lock();
    save_json(&headers_file()?, &list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unassigned_header_is_never_touched_and_pump_never_drops_below_100() {
        let mut ctrl = FanController::default();
        let unassigned = HeaderConfig {
            id: "fan_1".into(),
            label: "Fan 1".into(),
            role: HeaderRole::Unassigned,
            ..Default::default()
        };
        assert_eq!(safe_target_for_header(&unassigned, &mut ctrl, Some(80.0), Some(80.0)), HeaderTarget::BiosAuto);

        let pump_full = HeaderConfig {
            id: "fan_2".into(),
            label: "AIO Pump".into(),
            role: HeaderRole::Pump,
            pump_mode: PumpMode::Full100,
            min_duty_pct: 20, // even if someone passed 20, pump MUST stay 100%!
        };
        assert_eq!(safe_target_for_header(&pump_full, &mut ctrl, Some(30.0), Some(30.0)), HeaderTarget::Duty(100));

        let pump_bios = HeaderConfig {
            id: "fan_3".into(),
            label: "AIO Pump BIOS".into(),
            role: HeaderRole::Pump,
            pump_mode: PumpMode::BiosAuto,
            min_duty_pct: 100,
        };
        assert_eq!(safe_target_for_header(&pump_bios, &mut ctrl, Some(80.0), Some(80.0)), HeaderTarget::BiosAuto);
    }

    #[test]
    fn case_and_radiator_fans_respect_safe_floor_and_sensor_loss() {
        let mut ctrl = FanController::default();
        let case_fan = HeaderConfig {
            id: "fan_4".into(),
            label: "Case".into(),
            role: HeaderRole::CaseFan,
            min_duty_pct: 10, // below safe floor -> clamped to 30%
            ..Default::default()
        };
        assert_eq!(safe_target_for_header(&case_fan, &mut ctrl, Some(35.0), Some(40.0)), HeaderTarget::Duty(40));
        assert_eq!(safe_target_for_header(&case_fan, &mut ctrl, None, None), HeaderTarget::BiosAuto);
    }

    #[test]
    fn default_curve_matches_spec_and_pump_is_always_100() {
        let mut fc = FanController::default();
        assert_eq!(fc.evaluate(Some(45.0), Some(50.0)), FanTarget::Duty { fan_pct: 40, pump_pct: 100 });
        assert_eq!(fc.evaluate(Some(65.0), Some(58.0)), FanTarget::Duty { fan_pct: 70, pump_pct: 100 });
        assert_eq!(fc.evaluate(Some(60.0), Some(75.0)), FanTarget::Duty { fan_pct: 100, pump_pct: 100 });
    }

    #[test]
    fn hysteresis_prevents_oscillation_on_small_temp_dip() {
        let mut fc = FanController::default();
        assert_eq!(fc.evaluate(Some(75.0), None), FanTarget::Duty { fan_pct: 100, pump_pct: 100 });
        // Temp drops by 2°C (< 4°C hysteresis) -> fan holds 100%
        assert_eq!(fc.evaluate(Some(73.0), None), FanTarget::Duty { fan_pct: 100, pump_pct: 100 });
        // Temp drops by 10°C (>= 4°C hysteresis) -> fan ramps down cleanly to 70%
        assert_eq!(fc.evaluate(Some(65.0), None), FanTarget::Duty { fan_pct: 70, pump_pct: 100 });
    }

    #[test]
    fn sensor_loss_falls_back_to_bios_auto() {
        let mut fc = FanController::default();
        assert_eq!(fc.evaluate(Some(65.0), None), FanTarget::Duty { fan_pct: 70, pump_pct: 100 });
        assert_eq!(fc.evaluate(None, None), FanTarget::BiosAuto);
    }
}
