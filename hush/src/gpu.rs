//! Safe GPU tuning (Stage 4): MSI Afterburner profile switching + factory-bounded NVML power presets.
//! Hard rules:
//! - Never modifies VBIOS or voltage.
//! - Never exceeds NVML factory power limits.
//! - Only ONE tool controls the GPU at a time (if Afterburner is running, direct NVML tuning is refused).
//! - Any driver crash / GPU lost event automatically cancels and reverts the profile.
use crate::{hardware, procs::Proc, util::*};
use nvml_wrapper::{error::NvmlError, Nvml};
use serde::{Deserialize, Serialize};
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GpuMode {
    #[default]
    Stock,
    Quiet,
    Balanced,
    MaxPerf,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct GpuCapabilities {
    pub nvml_available: bool,
    pub gpu_name: String,
    pub default_power_w: Option<f64>,
    pub min_power_w: Option<f64>,
    pub max_power_w: Option<f64>,
    pub afterburner_path: Option<String>,
}

/// Persisted in `journal.json` before any GPU change so Watchdog or session end restores it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SavedGpu {
    pub afterburner_restore_slot: Option<u8>,
    pub nvml_orig_power_mw: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuHealth {
    Ok,
    DriverCrash(String),
}

/// Locates MSI Afterburner if installed in standard directories.
pub fn find_afterburner() -> Option<PathBuf> {
    for env_var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = std::env::var_os(env_var) {
            let p = PathBuf::from(base).join(r"MSI Afterburner\MSIAfterburner.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Queries read-only GPU tuning capabilities (factory power limits & Afterburner presence).
/// Works safely on non-NVIDIA machines with zero errors.
pub fn capabilities() -> GpuCapabilities {
    let mut caps = GpuCapabilities {
        afterburner_path: find_afterburner().map(|p| p.to_string_lossy().to_string()),
        ..Default::default()
    };
    if let Ok(nvml) = Nvml::init() {
        if let Ok(dev) = nvml.device_by_index(0) {
            caps.nvml_available = true;
            caps.gpu_name = dev.name().unwrap_or_default();
            if let Ok(def_mw) = dev.power_management_limit_default() {
                caps.default_power_w = Some(def_mw as f64 / 1000.0);
            }
            if let Ok(c) = dev.power_management_limit_constraints() {
                caps.min_power_w = Some(c.min_limit as f64 / 1000.0);
                caps.max_power_w = Some(c.max_limit as f64 / 1000.0);
            }
        }
    }
    caps
}

/// Computes a safe target power limit in milliwatts strictly within factory `[min_mw, max_mw]`.
pub fn target_power_mw(mode: GpuMode, default_mw: u32, min_mw: u32, max_mw: u32) -> Option<u32> {
    if min_mw == 0 || max_mw < min_mw || default_mw == 0 {
        return None;
    }
    let raw = match mode {
        GpuMode::Stock => return None,
        GpuMode::Quiet => ((default_mw as f64) * 0.80).round() as u32,
        GpuMode::Balanced => default_mw,
        // Never exceed factory max_mw, and cap at +15% over factory default as an extra safety ceiling.
        GpuMode::MaxPerf => max_mw.min(((default_mw as f64) * 1.15).round() as u32),
    };
    Some(raw.clamp(min_mw, max_mw))
}

/// Triggers an MSI Afterburner profile slot (1..=5).
pub fn apply_afterburner_slot(exe: &Path, slot: u8) -> Res<()> {
    if !(1..=5).contains(&slot) {
        return Err("Afterburner profile slot must be 1..=5".into());
    }
    if !exe.is_file() {
        return Err("MSI Afterburner executable not found".into());
    }
    Command::new(exe)
        .arg(format!("-Profile{slot}"))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Afterburner launch failed: {e}"))?;
    Ok(())
}

/// Applies either an Afterburner profile slot (preferred when Afterburner is installed and slot is set)
/// or a factory-bounded NVML power preset (only if no other GPU tuner is running).
pub fn apply(
    mode: GpuMode,
    afterburner_slot: Option<u8>,
    afterburner_restore_slot: u8,
    procs: &[Proc],
) -> Res<Option<SavedGpu>> {
    // 1. Afterburner integration path
    if let Some(slot) = afterburner_slot {
        let exe = find_afterburner().ok_or("MSI Afterburner is not installed")?;
        apply_afterburner_slot(&exe, slot)?;
        let restore = if (1..=5).contains(&afterburner_restore_slot) {
            afterburner_restore_slot
        } else {
            1
        };
        return Ok(Some(SavedGpu {
            afterburner_restore_slot: Some(restore),
            nvml_orig_power_mw: None,
        }));
    }

    if mode == GpuMode::Stock {
        return Ok(None);
    }

    // 2. Direct NVML path: refuse if another GPU tuning tool is running!
    let conflicts = hardware::conflicting_tools(procs);
    if let Some(c) = conflicts.iter().find(|c| c.scope == "gpu" || c.scope == "both") {
        return Err(format!("refused: {} is already controlling the GPU", c.name));
    }

    let nvml = Nvml::init().map_err(|e| format!("NVML unavailable: {e}"))?;
    let mut dev = nvml.device_by_index(0).map_err(|e| format!("NVIDIA GPU not found: {e}"))?;
    let orig_mw = dev.power_management_limit().map_err(|e| format!("cannot read GPU power limit: {e}"))?;
    let def_mw = dev.power_management_limit_default().map_err(|e| format!("cannot read default GPU power limit: {e}"))?;
    let constraints = dev.power_management_limit_constraints().map_err(|e| format!("GPU power limits not adjustable: {e}"))?;

    let Some(target) = target_power_mw(mode, def_mw, constraints.min_limit, constraints.max_limit) else {
        return Ok(None);
    };
    if target == orig_mw {
        return Ok(None);
    }
    dev.set_power_management_limit(target).map_err(|e| match e {
        NvmlError::NoPermission => "NVML power limit requires administrator privileges".to_string(),
        other => format!("NVML set power limit failed: {other}"),
    })?;

    Ok(Some(SavedGpu {
        afterburner_restore_slot: None,
        nvml_orig_power_mw: Some(orig_mw),
    }))
}

/// Sets a specific GPU power limit in watts strictly within factory NVML constraints.
/// Reads min/max dynamically from the card (never hardcoded) and refuses if Afterburner is active.
pub fn set_power_limit_watts(watts: u32, procs: &[Proc]) -> Res<u32> {
    let conflicts = hardware::conflicting_tools(procs);
    if let Some(c) = conflicts.iter().find(|c| c.scope == "gpu" || c.scope == "both") {
        return Err(format!("مرفوض: {} يتحكم بالكرت حالياً. أغلقه أولاً لمنع التعارض.", c.name));
    }
    let nvml = Nvml::init().map_err(|e| format!("NVML غير متاح: {e}"))?;
    let mut dev = nvml.device_by_index(0).map_err(|e| format!("لم يُعثر على كرت NVIDIA: {e}"))?;
    let orig_mw = dev.power_management_limit().map_err(|e| format!("تعذّرت قراءة حد الطاقة: {e}"))?;
    let c = dev.power_management_limit_constraints().map_err(|e| format!("حد الطاقة غير قابل للتعديل على هذا الكرت: {e}"))?;
    let target_mw = watts.saturating_mul(1000);
    if target_mw < c.min_limit || target_mw > c.max_limit {
        return Err(format!(
            "الحد المطلوب ({watts}W) خارج حدود المصنع المقروءة ({}W–{}W)",
            c.min_limit / 1000,
            c.max_limit / 1000
        ));
    }
    dev.set_power_management_limit(target_mw).map_err(|e| match e {
        NvmlError::NoPermission => "تعديل حد الطاقة يتطلب تشغيل المساعد المرفوع (صلاحية مدير)".to_string(),
        other => format!("فشل تعديل حد الطاقة عبر NVML: {other}"),
    })?;
    Ok(orig_mw)
}

/// Restores whatever `apply` changed (Afterburner stock slot and/or NVML original power limit).
pub fn restore(saved: &SavedGpu) -> Res<()> {
    let mut err: Option<String> = None;
    if let Some(slot) = saved.afterburner_restore_slot {
        if let Some(exe) = find_afterburner() {
            if let Err(e) = apply_afterburner_slot(&exe, slot) {
                err = Some(e);
            }
        }
    }
    if let Some(orig_mw) = saved.nvml_orig_power_mw {
        match Nvml::init().and_then(|n| {
            let mut d = n.device_by_index(0)?;
            d.set_power_management_limit(orig_mw)
        }) {
            Ok(()) => {}
            Err(e) => err = Some(format!("NVML restore failed: {e}")),
        }
    }
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Detects NVIDIA driver crash / GPU lost mid-session so the active GPU profile is auto-cancelled.
pub fn health_check() -> GpuHealth {
    let nvml = match Nvml::init() {
        Ok(n) => n,
        Err(NvmlError::DriverNotLoaded) => return GpuHealth::DriverCrash("NVIDIA driver not loaded".into()),
        Err(_) => return GpuHealth::Ok,
    };
    match nvml.device_by_index(0) {
        Ok(dev) => match dev.temperature(nvml_wrapper::enum_wrappers::device::TemperatureSensor::Gpu) {
            Ok(_) => GpuHealth::Ok,
            Err(NvmlError::GpuLost) => GpuHealth::DriverCrash("GPU lost / driver reset".into()),
            Err(NvmlError::ResetRequired) => GpuHealth::DriverCrash("GPU reset required".into()),
            Err(_) => GpuHealth::Ok,
        },
        Err(NvmlError::GpuLost) => GpuHealth::DriverCrash("GPU lost / driver reset".into()),
        Err(_) => GpuHealth::Ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_never_exceed_factory_limits() {
        // Example GTX 1660 Ti: default 120W (120_000 mW), min 70W, max 130W
        assert_eq!(target_power_mw(GpuMode::Stock, 120_000, 70_000, 130_000), None);
        assert_eq!(target_power_mw(GpuMode::Quiet, 120_000, 70_000, 130_000), Some(96_000));
        assert_eq!(target_power_mw(GpuMode::Balanced, 120_000, 70_000, 130_000), Some(120_000));
        assert_eq!(target_power_mw(GpuMode::MaxPerf, 120_000, 70_000, 130_000), Some(130_000));

        // Even if factory max were huge (e.g., 200W on a 120W card), cap at +15% (138W)
        assert_eq!(target_power_mw(GpuMode::MaxPerf, 120_000, 70_000, 200_000), Some(138_000));
    }

    #[test]
    fn refuses_direct_nvml_when_afterburner_is_running() {
        let procs = vec![Proc { pid: 99, ppid: 0, name: "MSIAfterburner.exe".into(), path: None }];
        let r = apply(GpuMode::MaxPerf, None, 1, &procs);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("MSI Afterburner"));
    }

    #[test]
    fn rejects_invalid_afterburner_slot() {
        assert!(apply_afterburner_slot(Path::new("C:\\nonexistent.exe"), 0).is_err());
        assert!(apply_afterburner_slot(Path::new("C:\\nonexistent.exe"), 6).is_err());
    }

    #[test]
    fn capabilities_safe_on_any_hardware() {
        let _ = capabilities();
    }
}
