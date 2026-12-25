//! Read-only hardware discovery, anti-cheat detection, and tuning-tool conflict checks.
//! Never modifies system state and never opens game or anti-cheat processes.
use crate::{procs::Proc, reg};
use serde::Serialize;
use std::{
    mem::{size_of, zeroed},
    path::Path,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// Known GPU / fan tuning utilities that must not fight with Hisn for hardware control.
const CONFLICT_TOOLS: &[(&str, &str, &str)] = &[
    ("msiafterburner.exe", "MSI Afterburner", "gpu"),
    ("precisionx_x64.exe", "EVGA Precision X1", "gpu"),
    ("gputweakiii.exe", "ASUS GPU Tweak III", "gpu"),
    ("gputweakii.exe", "ASUS GPU Tweak II", "gpu"),
    ("nvidiainspector.exe", "NVIDIA Inspector", "gpu"),
    ("fancontrol.exe", "Fan Control", "fan"),
    ("siv.exe", "Gigabyte SIV", "fan"),
    ("gcc.exe", "Gigabyte Control Center", "both"),
    ("armourycrate.exe", "ASUS Armoury Crate", "both"),
    ("argusmonitor.exe", "Argus Monitor", "fan"),
    ("speedfan.exe", "SpeedFan", "fan"),
];

/// File/folder markers inside a game directory that indicate kernel or active anti-cheat.
const AC_MARKERS: &[&str] = &[
    "easyanticheat",
    "easyanticheat_eos",
    "battleye",
    "vanguard",
    "eaanticheat",
    "faceit",
    "xigncode",
    "gameguard",
    "nprotect",
    "ricochet",
    "punkbuster",
    "pb",
];

#[derive(Serialize, Clone, Debug, Default)]
pub struct HardwareInfo {
    pub cpu_name: String,
    pub cpu_threads: u32,
    pub cpu_base_mhz: u32,
    pub gpu_name: String,
    pub gpu_vendor: String,
    pub gpu_vram_mb: u64,
    pub nvml_available: bool,
    pub ram_total_mb: u64,
    pub board_vendor: String,
    pub board_product: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ConflictTool {
    pub exe: String,
    pub name: String,
    /// "gpu", "fan", or "both"
    pub scope: String,
}

/// Detects CPU, GPU, RAM, and motherboard using read-only Registry / Win32 / NVML queries.
pub fn detect() -> HardwareInfo {
    let cpu_name = reg::string(reg::HKLM, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString")
        .unwrap_or_default()
        .trim()
        .to_string();
    let cpu_base_mhz = reg::dword(reg::HKLM, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "~MHz").unwrap_or(0);
    let cpu_threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);

    let mut ms: MEMORYSTATUSEX = unsafe { zeroed() };
    ms.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    let ram_total_mb = if unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 {
        ms.ullTotalPhys / (1024 * 1024)
    } else {
        0
    };

    let board_vendor = reg::string(reg::HKLM, r"HARDWARE\DESCRIPTION\System\BIOS", "BaseBoardManufacturer")
        .unwrap_or_default()
        .trim()
        .to_string();
    let board_product = reg::string(reg::HKLM, r"HARDWARE\DESCRIPTION\System\BIOS", "BaseBoardProduct")
        .unwrap_or_default()
        .trim()
        .to_string();

    // Try NVML first for NVIDIA GPUs (works without Admin via driver's nvml.dll).
    let (mut gpu_name, mut gpu_vendor, mut gpu_vram_mb, mut nvml_available) = (String::new(), String::new(), 0u64, false);
    if let Ok(nvml) = nvml_wrapper::Nvml::init() {
        if let Ok(dev) = nvml.device_by_index(0) {
            nvml_available = true;
            gpu_vendor = "NVIDIA".into();
            if let Ok(n) = dev.name() {
                gpu_name = n;
            }
            if let Ok(mem) = dev.memory_info() {
                gpu_vram_mb = mem.total / (1024 * 1024);
            }
        }
    }

    // Fallback to Windows Display class registry so non-NVIDIA systems still report GPU cleanly.
    if gpu_name.is_empty() {
        let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
        let mut best_vram = 0u64;
        for k in reg::subkeys(reg::HKLM, base) {
            let sub = format!("{base}\\{k}");
            let Some(desc) = reg::string(reg::HKLM, &sub, "DriverDesc") else { continue };
            if desc.to_lowercase().contains("basic display") {
                continue;
            }
            let vram = reg::qword(reg::HKLM, &sub, "HardwareInformation.qwMemorySize").unwrap_or(0) / (1024 * 1024);
            if gpu_name.is_empty() || vram > best_vram {
                best_vram = vram;
                gpu_vram_mb = vram;
                gpu_name = desc.trim().to_string();
                let low = gpu_name.to_lowercase();
                gpu_vendor = if low.contains("nvidia") {
                    "NVIDIA"
                } else if low.contains("amd") || low.contains("radeon") {
                    "AMD"
                } else if low.contains("intel") {
                    "Intel"
                } else {
                    "Other"
                }
                .into();
            }
        }
    }

    HardwareInfo {
        cpu_name,
        cpu_threads,
        cpu_base_mhz,
        gpu_name,
        gpu_vendor,
        gpu_vram_mb,
        nvml_available,
        ram_total_mb,
        board_vendor,
        board_product,
    }
}

/// Returns running GPU/fan tuning tools that could conflict with hardware control.
pub fn conflicting_tools(procs: &[Proc]) -> Vec<ConflictTool> {
    let mut out = vec![];
    for p in procs {
        let lname = p.lname();
        if let Some((exe, name, scope)) = CONFLICT_TOOLS.iter().find(|(e, _, _)| *e == lname) {
            if !out.iter().any(|c: &ConflictTool| c.exe == *exe) {
                out.push(ConflictTool {
                    exe: (*exe).into(),
                    name: (*name).into(),
                    scope: (*scope).into(),
                });
            }
        }
    }
    out
}

/// Running process prefixes that indicate an active kernel/system anti-cheat
/// (catches Valorant Vanguard, Call of Duty Ricochet, FACEIT, EAC, BattlEye, EA AntiCheat
/// even when the game folder itself has no obvious anti-cheat subfolder).
const AC_PROC_PREFIXES: &[&str] = &[
    "vgc",
    "vgtray",
    "vgk",
    "easyanticheat",
    "eac_",
    "beservice",
    "bedaisy",
    "faceitservice",
    "faceitclient",
    "eaanticheat",
    "atvi-randgrid",
    "ricochet",
    "mhyprot",
    "sguard",
    "npggsvc",
    "xigncode",
    "gameguard",
    "pnkbstr",
];

/// Returns true if any known anti-cheat service/process is currently running on the system.
pub fn anti_cheat_running(procs: &[Proc]) -> bool {
    procs.iter().any(|p| {
        let l = p.lname();
        AC_PROC_PREFIXES.iter().any(|pre| l.starts_with(pre))
    })
}

/// Read-only check: returns true if the game's folder (or immediate subdirs) contains known anti-cheat files.
pub fn has_anti_cheat(game_exe: &Path) -> bool {
    let Some(dir) = game_exe.parent() else { return false };
    let check_dir = |d: &Path| -> bool {
        std::fs::read_dir(d).into_iter().flatten().flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            AC_MARKERS.iter().any(|m| n == *m || n.starts_with(&format!("{m}_")) || n.starts_with(&format!("{m}.")))
        })
    };
    if check_dir(dir) {
        return true;
    }
    if let Some(parent) = dir.parent() {
        // Many Unreal/Unity games live in <GameRoot>\Binaries\Win64\game.exe
        let name = dir.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        if matches!(name.as_str(), "win64" | "win32" | "x64" | "bin" | "binaries") {
            if check_dir(parent) {
                return true;
            }
            if let Some(grand) = parent.parent() {
                if check_dir(grand) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hardware_without_panicking() {
        let hw = detect();
        assert!(hw.cpu_threads >= 1);
        assert!(hw.ram_total_mb > 0);
    }

    #[test]
    fn detects_conflicting_tools() {
        let procs = vec![
            Proc { pid: 10, ppid: 0, name: "MSIAfterburner.exe".into(), path: None },
            Proc { pid: 11, ppid: 0, name: "FanControl.exe".into(), path: None },
            Proc { pid: 12, ppid: 0, name: "notepad.exe".into(), path: None },
        ];
        let c = conflicting_tools(&procs);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "MSI Afterburner");
        assert_eq!(c[1].name, "Fan Control");
    }

    #[test]
    fn detects_anti_cheat_folder() {
        let tmp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("target")
            .join(format!("hisn_ac_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("EasyAntiCheat")).unwrap();
        let exe = tmp.join("game.exe");
        std::fs::write(&exe, b"").unwrap();
        assert!(has_anti_cheat(&exe));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detects_running_anti_cheat_processes() {
        let clean = vec![Proc { pid: 1, ppid: 0, name: "spotify.exe".into(), path: None }];
        assert!(!anti_cheat_running(&clean));
        for ac in ["vgc.exe", "BEService.exe", "EasyAntiCheat_EOS.exe", "FACEITService.exe", "EAAntiCheat.GameService.exe"] {
            let list = vec![Proc { pid: 2, ppid: 0, name: ac.into(), path: None }];
            assert!(anti_cheat_running(&list), "{ac} was not detected");
        }
    }
}
