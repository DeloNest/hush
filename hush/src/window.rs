//! Which process owns a window that covers its whole screen. Used only to suggest games
//! that are not in a launcher library. Reads window geometry; never touches the process.
use crate::util::*;
use std::{
    collections::HashSet,
    mem::{size_of, zeroed},
};
use windows_sys::Win32::{
    Foundation::{BOOL, HWND, LPARAM, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL},
    UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect,
        GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
    },
};

/// Returns the set of PIDs that currently own at least one visible titled top-level window.
/// Used to distinguish real desktop applications from headless background services.
pub fn visible_window_pids() -> HashSet<u32> {
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd) != 0 && GetWindowTextLengthW(hwnd) > 0 {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                let set = &mut *(lparam as *mut HashSet<u32>);
                set.insert(pid);
            }
        }
        1
    }
    let mut set = HashSet::new();
    unsafe { EnumWindows(Some(cb), &mut set as *mut HashSet<u32> as LPARAM) };
    set
}

pub fn fullscreen_pid() -> Option<u32> {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_null() || w == GetShellWindow() || w == GetDesktopWindow() {
            return None;
        }
        let mut c = [0u16; 64];
        GetClassNameW(w, c.as_mut_ptr(), c.len() as i32);
        if matches!(from_wide(&c).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return None;
        }
        let mut r: RECT = zeroed();
        if GetWindowRect(w, &mut r) == 0 {
            return None;
        }
        let m = MonitorFromWindow(w, MONITOR_DEFAULTTONULL);
        if m.is_null() {
            return None;
        }
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut mi) == 0 {
            return None;
        }
        let s = mi.rcMonitor;
        if r.left > s.left || r.top > s.top || r.right < s.right || r.bottom < s.bottom {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        (pid != 0).then_some(pid)
    }
}
