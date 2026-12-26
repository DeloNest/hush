//! Efficiency mode for background apps, the same thing Task Manager does: lower priority plus
//! EcoQoS, so Windows prefers the game for CPU time and fast cores. Their disk and memory
//! priority go down too, so a browser or a sync client cannot stall the game's loading and
//! asset streaming, and their memory is the first Windows reclaims when the game needs it.
//! Nothing is closed or suspended, and every change is recorded so it can be undone.
use crate::guard::{self, Handle};
use serde::{Deserialize, Serialize};
use std::{ffi::c_void, mem::size_of};
use windows_sys::Win32::System::Threading::{
    GetPriorityClass, GetProcessInformation, ProcessMemoryPriority, ProcessPowerThrottling, MEMORY_PRIORITY_INFORMATION, SetPriorityClass, SetProcessInformation, ABOVE_NORMAL_PRIORITY_CLASS,
    BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE,
};

/// Apps that are safe to slow down while playing. Voice chat, music, capture and overlays are left alone.
pub const CATEGORIES: &[(&str, &[&str])] = &[
    ("browsers", &["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe", "zen.exe", "librewolf.exe", "waterfox.exe", "thorium.exe", "floorp.exe", "browser.exe"]),
    ("sync", &["onedrive.exe", "dropbox.exe", "googledrivefs.exe", "icloudservices.exe", "iclouddrive.exe", "megasync.exe", "pcloud.exe", "nextcloud.exe", "boxsync.exe", "syncthing.exe", "cloud-drive-ui.exe", "seafile-applet.exe"]),
    ("updaters", &[
        "googleupdate.exe", "microsoftedgeupdate.exe", "adobearm.exe", "adobe desktop service.exe", "ccxprocess.exe", "coresync.exe", "adobeipcbroker.exe",
        "creative cloud.exe", "acrotray.exe", "jusched.exe", "softwareupdate.exe", "widgets.exe", "widgetservice.exe", "phoneexperiencehost.exe",
        "crossdeviceresume.exe", "msteamsupdate.exe", "officeclicktorun.exe", "filecoauth.exe", "msoia.exe", "update.exe",
    ]),
    ("chat", &["telegram.exe", "whatsapp.exe", "whatsapp.root.exe", "signal.exe", "messenger.exe", "viber.exe", "line.exe", "wechat.exe", "element.exe"]),
    ("work", &["slack.exe", "notion.exe", "olk.exe", "outlook.exe", "code.exe", "figma.exe", "postman.exe", "obsidian.exe", "winword.exe", "excel.exe", "powerpnt.exe", "onenote.exe", "evernote.exe", "todoist.exe", "clickup.exe"]),
];

pub fn category_of(lname: &str) -> Option<&'static str> {
    CATEGORIES.iter().find(|(_, n)| n.contains(&lname)).map(|(c, _)| *c)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub pid: u32,
    pub name: String,
    pub path: String,
    pub created: u64,
    pub prior: u32,
    /// Power throttling state before we changed it.
    pub ctl: u32,
    pub state: u32,
    pub lowered: bool,
    /// Memory and disk priority before we changed them (0 = unknown, restored to normal).
    #[serde(default)]
    pub mem: u32,
    #[serde(default)]
    pub io: u32,
}

const MEM_LOW: u32 = 2;
const MEM_NORMAL: u32 = 5;
/// Disk priority classes: 0 very low, 1 low, 2 normal. "Very low" can starve an app; "low" only yields.
const IO_LOW: u32 = 1;
const IO_NORMAL: u32 = 2;
const PROCESS_IO_PRIORITY: u32 = 33;

type NtProc = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32, *mut u32) -> i32;
type NtSetProc = unsafe extern "system" fn(*mut c_void, u32, *const c_void, u32) -> i32;
fn ntdll(name: &std::ffi::CStr) -> usize {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    unsafe {
        let m = GetModuleHandleW(crate::util::wide("ntdll.dll").as_ptr());
        if m.is_null() {
            return 0;
        }
        GetProcAddress(m, name.as_ptr() as _).map_or(0, |f| f as usize)
    }
}
fn get_io(h: &Handle) -> Option<u32> {
    let f = ntdll(c"NtQueryInformationProcess");
    if f == 0 {
        return None;
    }
    let f: NtProc = unsafe { std::mem::transmute(f) };
    let mut v = 0u32;
    (unsafe { f(h.raw() as _, PROCESS_IO_PRIORITY, &mut v as *mut u32 as _, 4, std::ptr::null_mut()) } == 0).then_some(v)
}
fn set_io(h: &Handle, v: u32) -> bool {
    let f = ntdll(c"NtSetInformationProcess");
    if f == 0 {
        return false;
    }
    let f: NtSetProc = unsafe { std::mem::transmute(f) };
    unsafe { f(h.raw() as _, PROCESS_IO_PRIORITY, &v as *const u32 as _, 4) == 0 }
}
fn get_mem(h: &Handle) -> Option<u32> {
    let mut m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: 0 };
    (unsafe { GetProcessInformation(h.raw(), ProcessMemoryPriority, &mut m as *mut _ as *mut c_void, size_of::<MEMORY_PRIORITY_INFORMATION>() as u32) } != 0).then_some(m.MemoryPriority)
}
fn set_mem(h: &Handle, v: u32) -> bool {
    let m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: v as _ };
    unsafe { SetProcessInformation(h.raw(), ProcessMemoryPriority, &m as *const _ as *const c_void, size_of::<MEMORY_PRIORITY_INFORMATION>() as u32) != 0 }
}

fn get_throttle(h: &Handle) -> Option<(u32, u32)> {
    let mut s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: 0, StateMask: 0 };
    let ok = unsafe { GetProcessInformation(h.raw(), ProcessPowerThrottling, &mut s as *mut _ as *mut c_void, size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32) };
    (ok != 0).then_some((s.ControlMask, s.StateMask))
}
fn set_throttle(h: &Handle, ctl: u32, state: u32) -> bool {
    let s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: ctl, StateMask: state };
    unsafe { SetProcessInformation(h.raw(), ProcessPowerThrottling, &s as *const _ as *const c_void, size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32) != 0 }
}

/// Reads what is there now; nothing changes yet. Save the entry first, then call `apply`.
pub fn prepare(h: &Handle, name: &str, path: &str, pid: u32) -> Result<Entry, String> {
    let created = guard::created(h)?;
    let prior = unsafe { GetPriorityClass(h.raw()) };
    let (ctl, state) = get_throttle(h).unwrap_or((0, 0));
    let lowered = prior == NORMAL_PRIORITY_CLASS || prior == ABOVE_NORMAL_PRIORITY_CLASS;
    let mem = get_mem(h).unwrap_or(0);
    let io = get_io(h).unwrap_or(0);
    Ok(Entry { pid, name: name.into(), path: path.into(), created, prior, ctl, state, lowered, mem, io })
}

pub fn apply(h: &Handle, e: &Entry) -> Result<(), String> {
    let p = !e.lowered || unsafe { SetPriorityClass(h.raw(), BELOW_NORMAL_PRIORITY_CLASS) } != 0;
    let q = set_throttle(h, PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_EXECUTION_SPEED);
    // Only ever lowered, never raised: an app already below these keeps its own choice.
    if e.mem == 0 || e.mem > MEM_LOW {
        set_mem(h, MEM_LOW);
    }
    if e.io == 0 || e.io > IO_LOW {
        set_io(h, IO_LOW);
    }
    if !p && !q {
        return Err("refused".into());
    }
    Ok(())
}

pub fn revert(h: &Handle, e: &Entry) {
    // If the app changed its own priority meanwhile, its choice wins.
    if e.lowered && unsafe { GetPriorityClass(h.raw()) } == BELOW_NORMAL_PRIORITY_CLASS {
        unsafe { SetPriorityClass(h.raw(), e.prior) };
    }
    set_throttle(h, e.ctl, e.state);
    if get_mem(h) == Some(MEM_LOW) {
        set_mem(h, if e.mem == 0 { MEM_NORMAL } else { e.mem });
    }
    if get_io(h) == Some(IO_LOW) {
        set_io(h, if e.io == 0 { IO_NORMAL } else { e.io });
    }
}
