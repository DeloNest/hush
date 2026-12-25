//! NVAPI interface for Windows GeForce GPUs (Stage 2):
//! - Read-only capability probing (GPU name, cooler & PStates20 availability).
//! - GPU fan speed control (0..100%) and restore-to-auto via `NvAPI_GPU_SetCoolerLevels` / `RestoreCoolerSettings`.
//! - Safe bounded Core & Memory clock offsets via `NvAPI_GPU_SetPstates20` (with 15s auto-revert managed by caller).
//! - Every unsupported call fails cleanly with a clear reason and never panics.
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LoadLibraryW},
};

type FnQueryInterface = unsafe extern "C" fn(u32) -> *const c_void;
type FnInitialize = unsafe extern "C" fn() -> i32;
type FnUnload = unsafe extern "C" fn() -> i32;
type FnEnumPhysicalGPUs = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> i32;
type FnGetFullName = unsafe extern "C" fn(*mut c_void, *mut u8) -> i32;
type FnSetCoolerLevels = unsafe extern "C" fn(*mut c_void, u32, *const NvGpuSetCoolerLevels) -> i32;
type FnRestoreCoolerSettings = unsafe extern "C" fn(*mut c_void, *const u32, u32) -> i32;
type FnSetPstates20 = unsafe extern "C" fn(*mut c_void, *const NvGpuPerfPstates20Info) -> i32;

const ID_INITIALIZE: u32 = 0x0150_E828;
const ID_UNLOAD: u32 = 0xD22B_DD7E;
const ID_ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const ID_GPU_GET_FULL_NAME: u32 = 0xCEEE_8E9F;
const ID_GPU_GET_COOLER_SETTINGS: u32 = 0xDA14_1340;
const ID_GPU_SET_COOLER_LEVELS: u32 = 0x891F_A0AE;
const ID_GPU_RESTORE_COOLER_SETTINGS: u32 = 0x8F6E_D0FB;
const ID_GPU_GET_PSTATES20: u32 = 0x6FF8_1213;
const ID_GPU_SET_PSTATES20: u32 = 0x0F4D_AE6B;

const NVAPI_COOLER_TARGET_ALL: u32 = 7;
const NVAPI_COOLER_POLICY_MANUAL: u32 = 1;
const NVAPI_COOLER_POLICY_DEFAULT: u32 = 16;

/// Hard safety bounds for user-requested clock offsets (MHz).
pub const CORE_OFFSET_MIN_MHZ: i32 = -200;
pub const CORE_OFFSET_MAX_MHZ: i32 = 150;
pub const MEM_OFFSET_MIN_MHZ: i32 = -500;
pub const MEM_OFFSET_MAX_MHZ: i32 = 600;
/// Safe minimum manual fan duty (%) so a GPU fan is never stalled under load.
pub const GPU_FAN_MIN_PCT: u32 = 30;
pub const GPU_FAN_MAX_PCT: u32 = 100;

#[repr(C)]
#[derive(Clone, Copy)]
struct NvCoolerLevel {
    current_level: u32,
    current_policy: u32,
}

#[repr(C)]
struct NvGpuSetCoolerLevels {
    version: u32,
    cooler: [NvCoolerLevel; 20],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvPstate20Delta {
    value: i32,
    min_value: i32,
    max_value: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvPstate20ClockEntry {
    domain_id: u32,
    type_id: u32,
    editable: u32,
    freq_delta_khz: NvPstate20Delta,
    data: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvPstate20VoltageEntry {
    domain_id: u32,
    editable: u32,
    value_uv: u32,
    value_delta_uv: NvPstate20Delta,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvPstate20Entry {
    pstate_id: u32,
    editable: u32,
    clocks: [NvPstate20ClockEntry; 8],
    base_voltages: [NvPstate20VoltageEntry; 4],
}

#[repr(C)]
struct NvGpuPerfPstates20Info {
    version: u32,
    editable: u32,
    num_pstates: u32,
    num_clocks: u32,
    num_base_voltages: u32,
    pstates: [NvPstate20Entry; 16],
    ov_num_voltages: u32,
    ov_voltages: [NvPstate20VoltageEntry; 4],
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct NvapiCapabilities {
    pub dll_loaded: bool,
    pub gpu_count: u32,
    pub gpu_name: String,
    pub fan_control_api_present: bool,
    pub fan_control_note: String,
    pub clock_offset_api_present: bool,
    pub clock_offset_note: String,
}

/// Validates clock offsets strictly within safe bounds before touching hardware.
pub fn validate_clock_offsets(core_mhz: i32, mem_mhz: i32) -> Res<()> {
    if !(CORE_OFFSET_MIN_MHZ..=CORE_OFFSET_MAX_MHZ).contains(&core_mhz) {
        return Err(format!(
            "إزاحة تردد النواة خارج النطاق الآمن ({CORE_OFFSET_MIN_MHZ}..=+{CORE_OFFSET_MAX_MHZ} MHz)"
        ));
    }
    if !(MEM_OFFSET_MIN_MHZ..=MEM_OFFSET_MAX_MHZ).contains(&mem_mhz) {
        return Err(format!(
            "إزاحة تردد الذاكرة خارج النطاق الآمن ({MEM_OFFSET_MIN_MHZ}..=+{MEM_OFFSET_MAX_MHZ} MHz)"
        ));
    }
    Ok(())
}

/// Validates manual GPU fan duty (%) within safe bounds (`30..=100%`).
pub fn validate_fan_pct(pct: u32) -> Res<()> {
    if !(GPU_FAN_MIN_PCT..=GPU_FAN_MAX_PCT).contains(&pct) {
        return Err(format!(
            "سرعة مروحة الكرت يجب أن تكون ضمن النطاق الآمن ({GPU_FAN_MIN_PCT}%..={GPU_FAN_MAX_PCT}%)"
        ));
    }
    Ok(())
}

struct NvSession {
    dll: HMODULE,
    qi: FnQueryInterface,
    gpu: *mut c_void,
}

impl Drop for NvSession {
    fn drop(&mut self) {
        unsafe {
            let unload_ptr = (self.qi)(ID_UNLOAD);
            if !unload_ptr.is_null() {
                let unload: FnUnload = std::mem::transmute(unload_ptr);
                let _ = unload();
            }
            if !self.dll.is_null() {
                FreeLibrary(self.dll);
            }
        }
    }
}

impl NvSession {
    fn open() -> Res<Self> {
        unsafe {
            let m = LoadLibraryW(wide("nvapi64.dll").as_ptr());
            if m.is_null() {
                return Err("nvapi64.dll غير موجود (لا يوجد تعريف NVIDIA)".into());
            }
            let Some(qi_ptr) = GetProcAddress(m, c"nvapi_QueryInterface".as_ptr() as _) else {
                FreeLibrary(m);
                return Err("تعذّر العثور على nvapi_QueryInterface".into());
            };
            let qi: FnQueryInterface = std::mem::transmute(qi_ptr);
            let init_ptr = qi(ID_INITIALIZE);
            if init_ptr.is_null() {
                FreeLibrary(m);
                return Err("تعذّر تهيئة NVAPI".into());
            }
            let init: FnInitialize = std::mem::transmute(init_ptr);
            if init() != 0 {
                FreeLibrary(m);
                return Err("فشل NvAPI_Initialize".into());
            }
            let enum_ptr = qi(ID_ENUM_PHYSICAL_GPUS);
            let mut gpu = std::ptr::null_mut();
            if !enum_ptr.is_null() {
                let enum_gpus: FnEnumPhysicalGPUs = std::mem::transmute(enum_ptr);
                let mut handles = [std::ptr::null_mut::<c_void>(); 64];
                let mut count = 0u32;
                if enum_gpus(handles.as_mut_ptr(), &mut count) == 0 && count > 0 {
                    gpu = handles[0];
                }
            }
            Ok(Self { dll: m, qi, gpu })
        }
    }
}

/// Probes `nvapi64.dll` read-only to report exact GPU name and which control interfaces exist.
pub fn probe() -> NvapiCapabilities {
    let mut caps = NvapiCapabilities::default();
    let s = match NvSession::open() {
        Ok(s) => s,
        Err(e) => {
            caps.fan_control_note = e.clone();
            caps.clock_offset_note = e;
            return caps;
        }
    };
    caps.dll_loaded = true;
    unsafe {
        if !s.gpu.is_null() {
            caps.gpu_count = 1;
            let name_ptr = (s.qi)(ID_GPU_GET_FULL_NAME);
            if !name_ptr.is_null() {
                let get_name: FnGetFullName = std::mem::transmute(name_ptr);
                let mut buf = [0u8; 64];
                if get_name(s.gpu, buf.as_mut_ptr()) == 0 {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    caps.gpu_name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
                }
            }
        }
        let has_cooler = !(s.qi)(ID_GPU_GET_COOLER_SETTINGS).is_null()
            && !(s.qi)(ID_GPU_SET_COOLER_LEVELS).is_null()
            && !(s.qi)(ID_GPU_RESTORE_COOLER_SETTINGS).is_null();
        caps.fan_control_api_present = has_cooler;
        caps.fan_control_note = if has_cooler {
            "التحكم المدمج بمروحة كرت الشاشة عبر NVAPI متوفر".into()
        } else {
            "التعريف لا يدعم واجهة NVAPI للتحكم بمروحة الكرت".into()
        };

        let has_p20 = !(s.qi)(ID_GPU_GET_PSTATES20).is_null() && !(s.qi)(ID_GPU_SET_PSTATES20).is_null();
        caps.clock_offset_api_present = has_p20;
        caps.clock_offset_note = if has_p20 {
            "إزاحة تردد النواة والذاكرة عبر NVAPI متوفرة (مع تراجع تلقائي خلال 15 ثانية)".into()
        } else {
            "التعريف لا يدعم واجهة PStates20 لإزاحة الترددات".into()
        };
    }
    caps
}

/// Sets manual GPU fan speed (`30..=100%`) via NVAPI.
pub fn set_fan_speed(pct: u32) -> Res<()> {
    validate_fan_pct(pct)?;
    let s = NvSession::open()?;
    if s.gpu.is_null() {
        return Err("لم يُعثر على كرت NVIDIA".into());
    }
    unsafe {
        let f_ptr = (s.qi)(ID_GPU_SET_COOLER_LEVELS);
        if f_ptr.is_null() {
            return Err("التحكم بمروحة الكرت غير مدعوم على هذا التعريف".into());
        }
        let set_cooler: FnSetCoolerLevels = std::mem::transmute(f_ptr);
        let mut levels = NvGpuSetCoolerLevels {
            version: (std::mem::size_of::<NvGpuSetCoolerLevels>() as u32) | (1 << 16),
            cooler: [NvCoolerLevel {
                current_level: pct,
                current_policy: NVAPI_COOLER_POLICY_MANUAL,
            }; 20],
        };
        levels.cooler[0].current_level = pct;
        levels.cooler[0].current_policy = NVAPI_COOLER_POLICY_MANUAL;
        let rc = set_cooler(s.gpu, NVAPI_COOLER_TARGET_ALL, &levels);
        if rc != 0 {
            return Err(format!("فشل ضبط مروحة الكرت عبر NVAPI (رمز {rc}) — قد يتطلب صلاحية مدير أو غير مدعوم على هذا التعريف"));
        }
    }
    Ok(())
}

/// Restores GPU fan speed to factory automatic / BIOS control.
pub fn restore_fan_auto() -> Res<()> {
    let s = NvSession::open()?;
    if s.gpu.is_null() {
        return Ok(());
    }
    unsafe {
        let f_ptr = (s.qi)(ID_GPU_RESTORE_COOLER_SETTINGS);
        if !f_ptr.is_null() {
            let restore: FnRestoreCoolerSettings = std::mem::transmute(f_ptr);
            if restore(s.gpu, std::ptr::null(), 0) == 0 {
                return Ok(());
            }
        }
        // Fallback: explicitly set policy back to DEFAULT
        let set_ptr = (s.qi)(ID_GPU_SET_COOLER_LEVELS);
        if !set_ptr.is_null() {
            let set_cooler: FnSetCoolerLevels = std::mem::transmute(set_ptr);
            let levels = NvGpuSetCoolerLevels {
                version: (std::mem::size_of::<NvGpuSetCoolerLevels>() as u32) | (1 << 16),
                cooler: [NvCoolerLevel {
                    current_level: 0,
                    current_policy: NVAPI_COOLER_POLICY_DEFAULT,
                }; 20],
            };
            let rc = set_cooler(s.gpu, NVAPI_COOLER_TARGET_ALL, &levels);
            if rc != 0 {
                return Err(format!("فشل إرجاع مروحة الكرت للوضع التلقائي (رمز {rc})"));
            }
        }
    }
    Ok(())
}

/// Applies bounded Core & Memory clock offsets (MHz) on P-State 0 via NVAPI PStates20.
/// Caller MUST enforce the 15-second confirmation timeout and revert to `(0, 0)` if unconfirmed!
pub fn set_clock_offsets(core_mhz: i32, mem_mhz: i32) -> Res<()> {
    validate_clock_offsets(core_mhz, mem_mhz)?;
    let s = NvSession::open()?;
    if s.gpu.is_null() {
        return Err("لم يُعثر على كرت NVIDIA".into());
    }
    unsafe {
        let f_ptr = (s.qi)(ID_GPU_SET_PSTATES20);
        if f_ptr.is_null() {
            return Err("إزاحة الترددات غير مدعومة على هذا التعريف".into());
        }
        let set_p20: FnSetPstates20 = std::mem::transmute(f_ptr);
        let mut info: NvGpuPerfPstates20Info = std::mem::zeroed();
        info.version = (std::mem::size_of::<NvGpuPerfPstates20Info>() as u32) | (2 << 16);
        info.num_pstates = 1;
        info.num_clocks = 2;
        info.pstates[0].pstate_id = 0; // P0 (3D performance state)
        // Domain 0 = Graphics core clock (kHz)
        info.pstates[0].clocks[0].domain_id = 0;
        info.pstates[0].clocks[0].freq_delta_khz.value = core_mhz * 1000;
        // Domain 4 = Memory clock (kHz)
        info.pstates[0].clocks[1].domain_id = 4;
        info.pstates[0].clocks[1].freq_delta_khz.value = mem_mhz * 1000;
        let rc = set_p20(s.gpu, &info);
        if rc != 0 {
            return Err(format!(
                "رفض تعريف NVIDIA تطبيق إزاحة الترددات (رمز {rc}) — قد يتطلب صلاحية مدير أو غير مدعوم على هذا التعريف"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvapi_probe_never_panics_on_any_machine() {
        let c = probe();
        assert!(!c.fan_control_note.is_empty());
        assert!(!c.clock_offset_note.is_empty());
    }

    #[test]
    fn rejects_unsafe_clock_offsets_and_fan_speeds() {
        assert!(validate_clock_offsets(0, 0).is_ok());
        assert!(validate_clock_offsets(100, 300).is_ok());
        assert!(validate_clock_offsets(300, 0).is_err());
        assert!(validate_clock_offsets(-250, 0).is_err());
        assert!(validate_clock_offsets(0, 900).is_err());
        assert!(validate_fan_pct(30).is_ok());
        assert!(validate_fan_pct(100).is_ok());
        assert!(validate_fan_pct(10).is_err());
        assert!(validate_fan_pct(105).is_err());
    }
}
