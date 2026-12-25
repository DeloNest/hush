//! Per-game JSON profiles: each game stores its own safe tuning settings and last session report.
//! Anti-cheat games default strictly to monitor-only mode.
use crate::{hardware, util::*};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::{Path, PathBuf}};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GamePriority {
    #[default]
    Default,
    AboveNormal,
    High,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PowerTarget {
    #[default]
    HighPerformance,
    OverlayBest,
    None,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SessionReport {
    pub timestamp: u64,
    pub duration_s: u64,
    pub avg_fps: Option<f64>,
    pub low_1_pct_fps: Option<f64>,
    pub max_gpu_temp_c: Option<u32>,
    pub max_cpu_temp_c: Option<f64>,
    pub thermal_events: u32,
    pub mode: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct GameProfile {
    /// When true, Hush never modifies the game process priority (mandatory default for anti-cheat games).
    pub monitor_only: bool,
    pub priority: GamePriority,
    pub power: PowerTarget,
    pub throttle_bg: bool,
    /// Optional Afterburner profile slot (1..=5).
    pub gpu_profile: Option<u8>,
    /// Afterburner stock slot to restore after gaming (default 1).
    pub afterburner_restore_slot: u8,
    /// Safe NVML power preset (used only when no Afterburner slot is configured and no conflict exists).
    pub gpu_mode: crate::gpu::GpuMode,
    /// Optional FanControl profile name (Stage 5).
    pub fan_profile: Option<String>,
    pub prev_report: Option<SessionReport>,
    pub last_report: Option<SessionReport>,
}

impl Default for GameProfile {
    fn default() -> Self {
        Self {
            monitor_only: false,
            priority: GamePriority::Default,
            power: PowerTarget::HighPerformance,
            throttle_bg: true,
            gpu_profile: None,
            afterburner_restore_slot: 1,
            gpu_mode: crate::gpu::GpuMode::Stock,
            fan_profile: None,
            prev_report: None,
            last_report: None,
        }
    }
}

fn file() -> Res<PathBuf> {
    Ok(state()?.join("profiles.json"))
}

pub fn load_all() -> BTreeMap<String, GameProfile> {
    file().and_then(|f| load_json(&f)).unwrap_or_default()
}

/// Returns the saved profile for `exe`, or a safe default (monitor-only if anti-cheat is detected).
pub fn get(exe: &Path) -> GameProfile {
    let k = path_key(exe);
    let mut p = load_all().remove(&k).unwrap_or_default();
    if hardware::has_anti_cheat(exe) {
        p.monitor_only = true;
        p.priority = GamePriority::Default;
    }
    p
}

pub fn save(exe: &Path, mut profile: GameProfile) -> Res<()> {
    if hardware::has_anti_cheat(exe) {
        // Hard safety rule: never raise process priority on an anti-cheat protected game.
        profile.monitor_only = true;
        profile.priority = GamePriority::Default;
    }
    let _l = lock();
    let mut all = load_all();
    all.insert(path_key(exe), profile);
    save_json(&file()?, &all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anti_cheat_game_forces_monitor_only_and_default_priority() {
        let tmp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("target")
            .join(format!("hisn_prof_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("BattlEye")).unwrap();
        let exe = tmp.join("online_game.exe");
        std::fs::write(&exe, b"").unwrap();

        let p = get(&exe);
        assert!(p.monitor_only);
        assert_eq!(p.priority, GamePriority::Default);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn profile_json_roundtrip() {
        let p = GameProfile {
            monitor_only: false,
            priority: GamePriority::AboveNormal,
            power: PowerTarget::HighPerformance,
            throttle_bg: true,
            gpu_profile: Some(2),
            afterburner_restore_slot: 1,
            gpu_mode: crate::gpu::GpuMode::Balanced,
            fan_profile: Some("Gaming".into()),
            prev_report: None,
            last_report: None,
        };
        let s = serde_json::to_string(&p).unwrap();
        let back: GameProfile = serde_json::from_str(&s).unwrap();
        assert_eq!(back.priority, GamePriority::AboveNormal);
        assert_eq!(back.power, PowerTarget::HighPerformance);
        assert_eq!(back.gpu_profile, Some(2));
    }
}
