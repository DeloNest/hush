//! Strict IPC protocol, per-user DACL Named Pipe server/client, and persistent elevated helper
//! for hardware control (`--hw-helper <parent_pid>`).
//! - Accepts ONLY a strict allowlist of JSON commands (`HelperRequest`).
//! - Named Pipe DACL grants access ONLY to SYSTEM, Administrators, and the current user SID.
//! - Clock offset changes automatically revert after 15 seconds unless explicitly confirmed.
//! - Parent process exit, crash, or Windows sleep (`PBT_APMSUSPEND`) triggers immediate full revert.
use crate::{
    gpu, guard,
    nvapi::{self, NvapiCapabilities},
    pawnio::{self, PawnIoProbe},
    procs,
    sensors::Telemetry,
    util::*,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    fs::OpenOptions,
    io::{BufRead, BufReader, Write},
    mem::{size_of, zeroed},
    os::windows::io::FromRawHandle,
    path::Path,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree, INVALID_HANDLE_VALUE},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{FlushFileBuffers, PIPE_ACCESS_DUPLEX},
    System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT},
};

pub const CLOCK_CONFIRM_SECS: u64 = 15;

/// Strict command allowlist accepted by `--hw-helper`. Unknown commands/fields are rejected.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum HelperRequest {
    Ping,
    ProbeHardware,
    ReadSensors,
    SetGpuPower { watts: u32 },
    SetGpuFan { pct: u32 },
    RestoreGpuFan,
    SetGpuClocks { core_mhz: i32, mem_mhz: i32 },
    ConfirmGpuClocks,
    RestoreBoardFansAuto,
    StartFps { pid: u32 },
    GetFps,
    StopFps,
    RevertAll,
    Shutdown,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HardwareProbeReport {
    pub nvapi: NvapiCapabilities,
    pub pawnio: PawnIoProbe,
    pub helper_elevated: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HelperResponse {
    Pong { pid: u32, elevated: bool, pending_clock_confirm_s: Option<u64> },
    Probe { report: HardwareProbeReport },
    Sensors { telemetry: Box<Telemetry> },
    FpsStatus { bench: crate::bench::BenchStatus },
    PendingConfirm { seconds: u64 },
    Ok,
    Error { message: String },
}

/// Tracks unconfirmed clock offset changes so they automatically revert after 15 seconds.
#[derive(Default, Clone, Debug)]
pub struct ClockGuard {
    pending_since: Option<Instant>,
    pub core_mhz: i32,
    pub mem_mhz: i32,
}

impl ClockGuard {
    pub fn arm(&mut self, core_mhz: i32, mem_mhz: i32) {
        self.core_mhz = core_mhz;
        self.mem_mhz = mem_mhz;
        self.pending_since = if core_mhz != 0 || mem_mhz != 0 {
            Some(Instant::now())
        } else {
            None
        };
    }

    pub fn confirm(&mut self) -> bool {
        self.pending_since.take().is_some()
    }

    pub fn remaining_secs(&self) -> Option<u64> {
        let t = self.pending_since?;
        let elapsed = t.elapsed().as_secs();
        Some(CLOCK_CONFIRM_SECS.saturating_sub(elapsed))
    }

    pub fn is_expired(&self) -> bool {
        self.pending_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(CLOCK_CONFIRM_SECS))
    }

    pub fn clear(&mut self) {
        self.pending_since = None;
        self.core_mhz = 0;
        self.mem_mhz = 0;
    }
}

/// Builds a strict SDDL string granting access ONLY to SYSTEM, Administrators, and `user_sid`.
/// Explicitly excludes Everyone (`WD`), Authenticated Users (`AU`), and AppContainer (`AC`).
pub fn pipe_sddl(user_sid: &str) -> Result<String, String> {
    if !user_sid.starts_with("S-1-5-21-") {
        return Err("invalid user SID format".into());
    }
    if !user_sid.chars().all(|c| c.is_ascii_digit() || c == 'S' || c == '-') {
        return Err("unsafe characters in user SID".into());
    }
    Ok(format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{user_sid})"))
}

/// Deterministic per-user Named Pipe path.
pub fn pipe_name(user_sid: &str) -> Result<String, String> {
    let _ = pipe_sddl(user_sid)?;
    Ok(format!(r"\\.\pipe\HushHwHelper_{user_sid}"))
}

/// Parses a single JSON line into a validated `HelperRequest`, rejecting unknown commands or extra fields.
pub fn parse_request(line: &str) -> Result<HelperRequest, String> {
    if line.len() > 4096 {
        return Err("request too large".into());
    }
    let val: serde_json::Value = serde_json::from_str(line.trim()).map_err(|e| format!("invalid json: {e}"))?;
    let obj = val.as_object().ok_or("request must be a JSON object")?;
    let cmd = obj.get("cmd").and_then(|v| v.as_str()).ok_or("missing cmd")?;
    let expected_keys: &[&str] = match cmd {
        "ping" | "probe_hardware" | "read_sensors" | "restore_gpu_fan" | "confirm_gpu_clocks" | "restore_board_fans_auto" | "get_fps" | "stop_fps" | "revert_all" | "shutdown" => &["cmd"],
        "start_fps" => &["cmd", "pid"],
        "set_gpu_power" => &["cmd", "watts"],
        "set_gpu_fan" => &["cmd", "pct"],
        "set_gpu_clocks" => &["cmd", "core_mhz", "mem_mhz"],
        _ => return Err("unknown command".into()),
    };
    if obj.len() != expected_keys.len() || !expected_keys.iter().all(|k| obj.contains_key(*k)) {
        return Err("unexpected fields in request".into());
    }
    serde_json::from_value::<HelperRequest>(val).map_err(|e| format!("invalid request: {e}"))
}

pub fn current_user_sid() -> Res<String> {
    guard::current_user_sid()
}

pub fn is_elevated() -> bool {
    guard::is_elevated()
}

/// Sends a single validated request to the running `--hw-helper` over the per-user Named Pipe.
pub fn send_request(req: &HelperRequest) -> Res<HelperResponse> {
    let sid = current_user_sid()?;
    let path = pipe_name(&sid)?;
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|_| "المساعد المرفوع غير متصل. اضغط «تفعيل التحكم المباشر» أولاً.".to_string())?;
    let line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    writeln!(f, "{line}").map_err(|e| format!("IPC write failed: {e}"))?;
    f.flush().map_err(|e| format!("IPC flush failed: {e}"))?;
    let mut reader = BufReader::new(f);
    let mut resp = String::new();
    reader.read_line(&mut resp).map_err(|e| format!("IPC read failed: {e}"))?;
    serde_json::from_str::<HelperResponse>(resp.trim()).map_err(|e| format!("IPC invalid response: {e}"))
}

/// Launches `hush-app.exe --hw-helper <parent_pid>` elevated via UAC (`ShellExecuteW("runas")`).
pub fn launch_elevated_helper() -> Res<()> {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_HIDE};
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = format!("--hw-helper {}", std::process::id());
    let (v, f, a) = (wide("runas"), wide(&me.to_string_lossy()), wide(&args));
    let r = unsafe { ShellExecuteW(null_mut(), v.as_ptr(), f.as_ptr(), a.as_ptr(), null(), SW_HIDE) };
    if (r as isize) <= 32 {
        return Err("تم رفض صلاحية المدير أو تعذّر تشغيل المساعد المرفوع.".into());
    }
    Ok(())
}

#[derive(Default)]
struct HelperState {
    orig_power_mw: Option<u32>,
    fan_modified: bool,
    clocks: ClockGuard,
    fps: Option<crate::bench::NativeEtwCollector>,
}

fn revert_hw(st: &mut HelperState) {
    st.fps = None;
    if st.clocks.core_mhz != 0 || st.clocks.mem_mhz != 0 {
        let _ = nvapi::set_clock_offsets(0, 0);
        st.clocks.clear();
    }
    if st.fan_modified {
        let _ = nvapi::restore_fan_auto();
        st.fan_modified = false;
    }
    if let Some(orig_mw) = st.orig_power_mw.take() {
        let _ = gpu::restore(&gpu::SavedGpu {
            afterburner_restore_slot: None,
            nvml_orig_power_mw: Some(orig_mw),
        });
    }
}

/// Spawns a hidden Win32 message-only window that listens for `WM_POWERBROADCAST` (`PBT_APMSUSPEND`)
/// so the helper immediately reverts GPU and fan settings before Windows enters Sleep/Suspend.
fn spawn_sleep_listener(stop: Arc<AtomicBool>, state: Arc<Mutex<HelperState>>) {
    use std::sync::OnceLock;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, TranslateMessage,
        HWND_MESSAGE, MSG, WM_POWERBROADCAST, WNDCLASSW,
    };
    const PBT_APMSUSPEND: usize = 0x0004;

    static SLEEP_STATE: OnceLock<Arc<Mutex<HelperState>>> = OnceLock::new();
    let _ = SLEEP_STATE.set(state);

    unsafe extern "system" fn wnd_proc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize {
        if msg == WM_POWERBROADCAST && wparam == PBT_APMSUSPEND {
            if let Some(st) = SLEEP_STATE.get() {
                if let Ok(mut g) = st.lock() {
                    revert_hw(&mut g);
                }
            }
        }
        DefWindowProcW(hwnd as _, msg, wparam, lparam)
    }

    std::thread::spawn(move || unsafe {
        let cls = wide("HushSleepGuard");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(0, cls.as_ptr(), cls.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), null_mut(), null());
        if hwnd.is_null() {
            return;
        }
        let mut msg: MSG = zeroed();
        while !stop.load(Ordering::Relaxed) && GetMessageW(&mut msg, hwnd, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// Entry point for the persistent elevated hardware helper (`--hw-helper <parent_pid>`).
pub fn run_helper(parent_pid: u32) {
    let Ok(sid) = current_user_sid() else { return };
    let Ok(sddl) = pipe_sddl(&sid) else { return };
    let Ok(pname) = pipe_name(&sid) else { return };
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(HelperState::default()));

    // Listen for Windows Sleep/Suspend to revert GPU & fans to Stock/BIOS Auto before sleep.
    spawn_sleep_listener(stop.clone(), state.clone());

    // Watchdog thread: if parent GUI exits or is killed, revert all GPU/fan changes immediately.
    {
        let s_stop = stop.clone();
        let s_state = state.clone();
        let p_copy = pname.clone();
        std::thread::spawn(move || {
            guard::wait_exit(parent_pid);
            s_stop.store(true, Ordering::SeqCst);
            revert_hw(&mut s_state.lock().unwrap());
            // Wake up ConnectNamedPipe if blocked
            let _ = OpenOptions::new().read(true).write(true).open(&p_copy);
        });
    }

    // 15-second clock-offset auto-revert timer thread
    {
        let s_stop = stop.clone();
        let s_state = state.clone();
        std::thread::spawn(move || {
            while !s_stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                let mut g = s_state.lock().unwrap();
                if g.clocks.is_expired() {
                    let _ = nvapi::set_clock_offsets(0, 0);
                    g.clocks.clear();
                }
            }
        });
    }

    let elevated = is_elevated();
    let mut sd: *mut c_void = null_mut();
    let ok_sd = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(&sddl).as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ) != 0
    };
    if !ok_sd || sd.is_null() {
        return;
    }

    while !stop.load(Ordering::Relaxed) {
        let mut sa: SECURITY_ATTRIBUTES = unsafe { zeroed() };
        sa.nLength = size_of::<SECURITY_ATTRIBUTES>() as u32;
        sa.lpSecurityDescriptor = sd;
        sa.bInheritHandle = 0;

        let pipe = unsafe {
            CreateNamedPipeW(
                wide(&pname).as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                8192,
                8192,
                0,
                &sa,
            )
        };
        if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let connected = unsafe { ConnectNamedPipe(pipe, null_mut()) != 0 };
        if stop.load(Ordering::Relaxed) {
            unsafe {
                DisconnectNamedPipe(pipe);
                CloseHandle(pipe);
            }
            break;
        }
        if !connected {
            // Client may have connected between CreateNamedPipeW and ConnectNamedPipe (ERROR_PIPE_CONNECTED = 535)
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err != 535 {
                unsafe { CloseHandle(pipe) };
                continue;
            }
        }

        // Handle one request per connection cleanly
        let mut file = unsafe { std::fs::File::from_raw_handle(pipe as _) };
        let mut line = String::new();
        {
            let mut reader = BufReader::new(&file);
            let _ = reader.read_line(&mut line);
        }
        let resp = match parse_request(&line) {
            Err(e) => HelperResponse::Error { message: e },
            Ok(req) => handle_request(req, &state, &stop, elevated),
        };
        if let Ok(out) = serde_json::to_string(&resp) {
            let _ = writeln!(file, "{out}");
            let _ = file.flush();
        }
        unsafe {
            FlushFileBuffers(pipe);
            DisconnectNamedPipe(pipe);
        }
        // `file` owns `pipe` and closes it on drop
        drop(file);
    }

    revert_hw(&mut state.lock().unwrap());
    unsafe { LocalFree(sd) };
}

fn handle_request(req: HelperRequest, state: &Arc<Mutex<HelperState>>, stop: &Arc<AtomicBool>, elevated: bool) -> HelperResponse {
    match req {
        HelperRequest::Ping => HelperResponse::Pong {
            pid: std::process::id(),
            elevated,
            pending_clock_confirm_s: state.lock().unwrap().clocks.remaining_secs(),
        },
        HelperRequest::ProbeHardware => HelperResponse::Probe {
            report: HardwareProbeReport {
                nvapi: nvapi::probe(),
                pawnio: pawnio::probe(),
                helper_elevated: elevated,
            },
        },
        HelperRequest::ReadSensors => {
            let hub = crate::sensors::SensorHub::new();
            HelperResponse::Sensors {
                telemetry: Box::new(hub.sample()),
            }
        }
        HelperRequest::SetGpuPower { watts } => {
            let all = procs::snapshot();
            match gpu::set_power_limit_watts(watts, &all) {
                Ok(orig_mw) => {
                    let mut g = state.lock().unwrap();
                    if g.orig_power_mw.is_none() {
                        g.orig_power_mw = Some(orig_mw);
                    }
                    HelperResponse::Ok
                }
                Err(message) => HelperResponse::Error { message },
            }
        }
        HelperRequest::SetGpuFan { pct } => {
            let all = procs::snapshot();
            let conflicts = crate::hardware::conflicting_tools(&all);
            if let Some(c) = conflicts.iter().find(|c| c.scope == "gpu" || c.scope == "fan" || c.scope == "both") {
                return HelperResponse::Error {
                    message: format!("مرفوض: {} يتحكم بالمراوح أو الكرت حالياً.", c.name),
                };
            }
            match nvapi::set_fan_speed(pct) {
                Ok(()) => {
                    state.lock().unwrap().fan_modified = true;
                    HelperResponse::Ok
                }
                Err(message) => HelperResponse::Error { message },
            }
        }
        HelperRequest::RestoreGpuFan => match nvapi::restore_fan_auto() {
            Ok(()) => {
                state.lock().unwrap().fan_modified = false;
                HelperResponse::Ok
            }
            Err(message) => HelperResponse::Error { message },
        },
        HelperRequest::SetGpuClocks { core_mhz, mem_mhz } => {
            let all = procs::snapshot();
            let conflicts = crate::hardware::conflicting_tools(&all);
            if let Some(c) = conflicts.iter().find(|c| c.scope == "gpu" || c.scope == "both") {
                return HelperResponse::Error {
                    message: format!("مرفوض: {} يتحكم بالكرت حالياً.", c.name),
                };
            }
            match nvapi::set_clock_offsets(core_mhz, mem_mhz) {
                Ok(()) => {
                    let mut g = state.lock().unwrap();
                    g.clocks.arm(core_mhz, mem_mhz);
                    if core_mhz != 0 || mem_mhz != 0 {
                        HelperResponse::PendingConfirm { seconds: CLOCK_CONFIRM_SECS }
                    } else {
                        HelperResponse::Ok
                    }
                }
                Err(message) => HelperResponse::Error { message },
            }
        }
        HelperRequest::ConfirmGpuClocks => {
            state.lock().unwrap().clocks.confirm();
            HelperResponse::Ok
        }
        HelperRequest::RestoreBoardFansAuto => {
            // Board headers remain on BIOS Auto unless explicitly controlled; reset any FanControl state too.
            let _ = crate::fans::restore(&crate::fans::SavedFan {
                fancontrol_restore_config: Some("default.json".into()),
            });
            HelperResponse::Ok
        }
        HelperRequest::StartFps { pid } => {
            let mut g = state.lock().unwrap();
            if let Some(col) = g.fps.as_ref() {
                col.set_pid(pid);
                HelperResponse::Ok
            } else {
                match crate::bench::NativeEtwCollector::start(pid) {
                    Ok(col) => {
                        g.fps = Some(col);
                        HelperResponse::Ok
                    }
                    Err(message) => HelperResponse::Error { message },
                }
            }
        }
        HelperRequest::GetFps => {
            let g = state.lock().unwrap();
            let bench = g.fps.as_ref().map(|c| c.snapshot()).unwrap_or_else(|| crate::bench::BenchStatus {
                state: "idle".into(),
                pid: None,
                presentmon_found: true,
                stats: None,
            });
            HelperResponse::FpsStatus { bench }
        }
        HelperRequest::StopFps => {
            state.lock().unwrap().fps = None;
            HelperResponse::Ok
        }
        HelperRequest::RevertAll => {
            revert_hw(&mut state.lock().unwrap());
            HelperResponse::Ok
        }
        HelperRequest::Shutdown => {
            revert_hw(&mut state.lock().unwrap());
            stop.store(true, Ordering::SeqCst);
            HelperResponse::Ok
        }
    }
}

/// Ensures `Path` is unused warning-free if needed.
#[allow(dead_code)]
fn _keep_path(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sddl_restricts_to_user_and_admins_never_everyone_or_appcontainer() {
        let sddl = pipe_sddl("S-1-5-21-123456789-987654321-111111111-1001").unwrap();
        assert!(sddl.contains("(A;;GRGW;;;S-1-5-21-123456789-987654321-111111111-1001)"));
        assert!(sddl.contains("(A;;GA;;;SY)"));
        assert!(sddl.contains("(A;;GA;;;BA)"));
        assert!(!sddl.contains("WD"));
        assert!(!sddl.contains("AC"));
    }

    #[test]
    fn rejects_invalid_sid_injection() {
        assert!(pipe_sddl("S-1-5-21-123)(A;;GA;;;WD").is_err());
        assert!(pipe_sddl("WD").is_err());
    }

    #[test]
    fn allowlist_accepts_known_and_rejects_unknown_commands() {
        assert_eq!(parse_request(r#"{"cmd":"ping"}"#).unwrap(), HelperRequest::Ping);
        assert_eq!(parse_request(r#"{"cmd":"set_gpu_power","watts":100}"#).unwrap(), HelperRequest::SetGpuPower { watts: 100 });
        assert_eq!(parse_request(r#"{"cmd":"set_gpu_clocks","core_mhz":50,"mem_mhz":200}"#).unwrap(), HelperRequest::SetGpuClocks { core_mhz: 50, mem_mhz: 200 });
        assert!(parse_request(r#"{"cmd":"exec_shell","arg":"whoami"}"#).is_err());
        assert!(parse_request(r#"{"cmd":"ping","extra":1}"#).is_err());
    }

    #[test]
    fn clock_guard_arms_and_confirms() {
        let mut cg = ClockGuard::default();
        assert_eq!(cg.remaining_secs(), None);
        cg.arm(75, 200);
        assert!(cg.remaining_secs().is_some());
        assert!(!cg.is_expired());
        assert!(cg.confirm());
        assert_eq!(cg.remaining_secs(), None);
    }
}
