//! Read-only PawnIO interface (Stage 1: ZERO writes to fan PWM/duty registers).
//! Uses ONLY Microsoft-signed PawnIO (`PawnIOLib.dll` + signed `.bin` modules) — NEVER WinRing0.
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::{
    ffi::{c_char, c_void, CString},
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HANDLE, HMODULE},
    System::LibraryLoader::{GetProcAddress, LoadLibraryW},
};

type FnVersion = unsafe extern "system" fn(*mut u32) -> i32;
type FnOpen = unsafe extern "system" fn(*mut HANDLE) -> i32;
type FnLoad = unsafe extern "system" fn(HANDLE, *const u8, usize) -> i32;
type FnExecute = unsafe extern "system" fn(HANDLE, *const c_char, *const u64, usize, *mut u64, usize, *mut usize) -> i32;
type FnClose = unsafe extern "system" fn(HANDLE) -> i32;

const PAWNIO_DLL: &str = r"C:\Program Files\PawnIO\PawnIOLib.dll";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SuperIoChip {
    pub port: u16,
    pub chip_id: u16,
    pub name: String,
    pub fan_channels: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PawnIoProbe {
    pub dll_loaded: bool,
    pub version: Option<String>,
    pub driver_accessible: bool,
    pub access_note: String,
    pub modules_dir: String,
    pub modules_found: Vec<String>,
    pub detected_chips: Vec<SuperIoChip>,
}

/// Identifies known ITE / Nuvoton SuperIO chip IDs without touching any fan control registers.
pub fn identify_superio_chip(chip_id: u16) -> Option<(&'static str, u8)> {
    match chip_id {
        0x8688 => Some(("ITE IT8688E", 5)),
        0x8686 => Some(("ITE IT8686E", 5)),
        0x8689 => Some(("ITE IT8689E", 6)),
        0x8792 => Some(("ITE IT8792E / IT8795E", 3)),
        0x8795 => Some(("ITE IT87952E", 3)),
        0x8728 => Some(("ITE IT8728F", 3)),
        0x8620 => Some(("ITE IT8620E", 5)),
        0x8628 => Some(("ITE IT8628E", 5)),
        0xC803 => Some(("Nuvoton NCT6791D", 6)),
        0xC911 => Some(("Nuvoton NCT6792D", 6)),
        0xD121 => Some(("Nuvoton NCT6793D", 6)),
        0xD352 => Some(("Nuvoton NCT6795D", 6)),
        0xD423 => Some(("Nuvoton NCT6796D", 7)),
        0xD451 => Some(("Nuvoton NCT6797D", 7)),
        0xD428 => Some(("Nuvoton NCT6798D", 7)),
        _ => None,
    }
}

pub fn format_version(raw: u32) -> String {
    format!("{}.{}.{}", (raw >> 16) & 0xFF, (raw >> 8) & 0xFF, raw & 0xFF)
}

pub fn modules_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(r"Hush\pawnio")
}

/// Dynamically loaded handle to `PawnIOLib.dll` (exact C API from `PawnIOLib.h`).
pub struct PawnIoLib {
    module: HMODULE,
    f_version: FnVersion,
    f_open: FnOpen,
    f_load: FnLoad,
    f_execute: FnExecute,
    f_close: FnClose,
}

impl Drop for PawnIoLib {
    fn drop(&mut self) {
        if !self.module.is_null() {
            unsafe { FreeLibrary(self.module) };
        }
    }
}

impl PawnIoLib {
    pub fn load() -> Res<Self> {
        let p = Path::new(PAWNIO_DLL);
        if !p.is_file() {
            return Err("PawnIOLib.dll غير مثبّت في C:\\Program Files\\PawnIO".into());
        }
        unsafe {
            let m = LoadLibraryW(wide(PAWNIO_DLL).as_ptr());
            if m.is_null() {
                return Err("تعذّر تحميل PawnIOLib.dll".into());
            }
            let sym = |name: &[u8]| -> Option<*const c_void> {
                GetProcAddress(m, name.as_ptr()).map(|f| f as *const c_void)
            };
            let (Some(fv), Some(fo), Some(fl), Some(fe), Some(fc)) = (
                sym(b"pawnio_version\0"),
                sym(b"pawnio_open\0"),
                sym(b"pawnio_load\0"),
                sym(b"pawnio_execute\0"),
                sym(b"pawnio_close\0"),
            ) else {
                FreeLibrary(m);
                return Err("إصدار PawnIOLib.dll غير متوافق".into());
            };
            Ok(Self {
                module: m,
                f_version: std::mem::transmute::<*const c_void, FnVersion>(fv),
                f_open: std::mem::transmute::<*const c_void, FnOpen>(fo),
                f_load: std::mem::transmute::<*const c_void, FnLoad>(fl),
                f_execute: std::mem::transmute::<*const c_void, FnExecute>(fe),
                f_close: std::mem::transmute::<*const c_void, FnClose>(fc),
            })
        }
    }

    pub fn version(&self) -> Res<String> {
        let mut v = 0u32;
        let hr = unsafe { (self.f_version)(&mut v) };
        if hr < 0 {
            return Err(format!("pawnio_version failed: 0x{hr:08x}"));
        }
        Ok(format_version(v))
    }

    pub fn open(&self) -> Res<PawnIoHandle<'_>> {
        let mut h: HANDLE = null_mut();
        let hr = unsafe { (self.f_open)(&mut h) };
        if hr < 0 || h.is_null() {
            return Err(format!("pawnio_open failed: 0x{hr:08x} (يتطلب صلاحية مدير)"));
        }
        Ok(PawnIoHandle { lib: self, h })
    }
}

pub struct PawnIoHandle<'a> {
    lib: &'a PawnIoLib,
    h: HANDLE,
}

impl Drop for PawnIoHandle<'_> {
    fn drop(&mut self) {
        if !self.h.is_null() {
            unsafe { (self.lib.f_close)(self.h) };
        }
    }
}

impl PawnIoHandle<'_> {
    pub fn load_module(&self, blob: &[u8]) -> Res<()> {
        let hr = unsafe { (self.lib.f_load)(self.h, blob.as_ptr(), blob.len()) };
        if hr < 0 {
            return Err(format!("pawnio_load failed: 0x{hr:08x}"));
        }
        Ok(())
    }

    pub fn execute(&self, fn_name: &str, input: &[u64], out_len: usize) -> Res<Vec<u64>> {
        let c_name = CString::new(fn_name).map_err(|e| e.to_string())?;
        let mut out = vec![0u64; out_len];
        let mut written = 0usize;
        let hr = unsafe {
            (self.lib.f_execute)(
                self.h,
                c_name.as_ptr(),
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        if hr < 0 {
            return Err(format!("pawnio_execute({fn_name}) failed: 0x{hr:08x}"));
        }
        out.truncate(written);
        Ok(out)
    }
}

/// Read-only PawnIO probe: checks DLL, version, driver accessibility, and available signed modules.
pub fn probe() -> PawnIoProbe {
    let dir = modules_dir();
    let mut modules_found = vec![];
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("bin")) {
                if let Some(n) = p.file_name() {
                    modules_found.push(n.to_string_lossy().to_string());
                }
            }
        }
    }

    let mut out = PawnIoProbe {
        modules_dir: dir.to_string_lossy().to_string(),
        modules_found,
        ..Default::default()
    };

    let lib = match PawnIoLib::load() {
        Ok(l) => l,
        Err(e) => {
            out.access_note = e;
            return out;
        }
    };
    out.dll_loaded = true;
    out.version = lib.version().ok();

    match lib.open() {
        Ok(_handle) => {
            out.driver_accessible = true;
            if out.modules_found.is_empty() {
                out.access_note = "تعريف PawnIO متصل وجاهز؛ أضف موديولات LpcIO.bin وIntelMSR.bin الموقّعة في مجلد pawnio لتفعيل قراءة اللوحة والمعالج.".into();
            } else {
                out.access_note = "تعريف PawnIO متصل والموديولات جاهزة.".into();
            }
        }
        Err(e) => {
            out.driver_accessible = false;
            out.access_note = e;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_gigabyte_z390_ite_superio_chips() {
        assert_eq!(identify_superio_chip(0x8688), Some(("ITE IT8688E", 5)));
        assert_eq!(identify_superio_chip(0x8792), Some(("ITE IT8792E / IT8795E", 3)));
        assert_eq!(identify_superio_chip(0xFFFF), None);
    }

    #[test]
    fn formats_pawnio_version() {
        assert_eq!(format_version((2 << 16) | (1 << 8) | 3), "2.1.3");
    }

    #[test]
    fn probe_never_panics_without_admin() {
        let p = probe();
        assert!(!p.modules_dir.is_empty());
    }
}
