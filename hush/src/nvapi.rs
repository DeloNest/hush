//! Read-only NVAPI capability probe (Stage 1: ZERO writes to GPU hardware).
//! Complements NVML on Windows where GeForce drivers return NOT_SUPPORTED for fan & clock writes.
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

// Verified NVAPI query interface IDs (official NVIDIA nvapi64.dll)
const ID_INITIALIZE: u32 = 0x0150_E828;
const ID_UNLOAD: u32 = 0xD22B_DD7E;
const ID_ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const ID_GPU_GET_FULL_NAME: u32 = 0xCEEE_8E9F;
const ID_GPU_GET_COOLER_SETTINGS: u32 = 0xDA14_1340;
const ID_GPU_SET_COOLER_LEVELS: u32 = 0x891F_A0AE;
const ID_GPU_RESTORE_COOLER_SETTINGS: u32 = 0x8F6E_D0FB;
const ID_GPU_GET_PSTATES20: u32 = 0x6FF8_1213;
const ID_GPU_SET_PSTATES20: u32 = 0x0F4D_AE6B;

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

struct LoadedDll(HMODULE);
impl Drop for LoadedDll {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { FreeLibrary(self.0) };
        }
    }
}

/// Probes `nvapi64.dll` read-only to report exact GPU name and which control interfaces exist.
/// Never calls any setter in Stage 1.
pub fn probe() -> NvapiCapabilities {
    let mut caps = NvapiCapabilities::default();
    unsafe {
        let m = LoadLibraryW(wide("nvapi64.dll").as_ptr());
        if m.is_null() {
            caps.fan_control_note = "nvapi64.dll غير موجود (الجهاز لا يحتوي على تعريف NVIDIA)".into();
            caps.clock_offset_note = caps.fan_control_note.clone();
            return caps;
        }
        let _dll = LoadedDll(m);
        let Some(qi_ptr) = GetProcAddress(m, b"nvapi_QueryInterface\0".as_ptr()) else {
            caps.fan_control_note = "تعذّر العثور على nvapi_QueryInterface".into();
            caps.clock_offset_note = caps.fan_control_note.clone();
            return caps;
        };
        let qi: FnQueryInterface = std::mem::transmute(qi_ptr);
        caps.dll_loaded = true;

        let init_ptr = qi(ID_INITIALIZE);
        if init_ptr.is_null() {
            caps.fan_control_note = "تعذّر تهيئة NVAPI".into();
            caps.clock_offset_note = caps.fan_control_note.clone();
            return caps;
        }
        let init: FnInitialize = std::mem::transmute(init_ptr);
        if init() != 0 {
            caps.fan_control_note = "فشل NvAPI_Initialize".into();
            caps.clock_offset_note = caps.fan_control_note.clone();
            return caps;
        }

        // Enumerate physical GPUs (read-only)
        let enum_ptr = qi(ID_ENUM_PHYSICAL_GPUS);
        if !enum_ptr.is_null() {
            let enum_gpus: FnEnumPhysicalGPUs = std::mem::transmute(enum_ptr);
            let mut handles = [std::ptr::null_mut::<c_void>(); 64];
            let mut count = 0u32;
            if enum_gpus(handles.as_mut_ptr(), &mut count) == 0 && count > 0 {
                caps.gpu_count = count;
                let name_ptr = qi(ID_GPU_GET_FULL_NAME);
                if !name_ptr.is_null() {
                    let get_name: FnGetFullName = std::mem::transmute(name_ptr);
                    let mut buf = [0u8; 64];
                    if get_name(handles[0], buf.as_mut_ptr()) == 0 {
                        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                        caps.gpu_name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
                    }
                }
            }
        }

        // Verify presence of cooler & clock offset interfaces (without invoking any write)
        let has_get_cooler = !qi(ID_GPU_GET_COOLER_SETTINGS).is_null();
        let has_set_cooler = !qi(ID_GPU_SET_COOLER_LEVELS).is_null();
        let has_res_cooler = !qi(ID_GPU_RESTORE_COOLER_SETTINGS).is_null();
        caps.fan_control_api_present = has_get_cooler && has_set_cooler && has_res_cooler;
        caps.fan_control_note = if caps.fan_control_api_present {
            "واجهات NVAPI للتحكم بمروحة الكرت وإرجاعها متوفرة (جاهز للمرحلة 2)".into()
        } else {
            "التعريف لا يوفر واجهة NVAPI للتحكم بمروحة الكرت".into()
        };

        let has_get_p20 = !qi(ID_GPU_GET_PSTATES20).is_null();
        let has_set_p20 = !qi(ID_GPU_SET_PSTATES20).is_null();
        caps.clock_offset_api_present = has_get_p20 && has_set_p20;
        caps.clock_offset_note = if caps.clock_offset_api_present {
            "واجهات NVAPI لإزاحة تردد النواة والذاكرة متوفرة (مع تراجع تلقائي 15 ثانية في المرحلة 2)".into()
        } else {
            "التعريف لا يوفر واجهة PStates20 لإزاحة الترددات".into()
        };

        let unload_ptr = qi(ID_UNLOAD);
        if !unload_ptr.is_null() {
            let unload: FnUnload = std::mem::transmute(unload_ptr);
            let _ = unload();
        }
    }
    caps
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
}
