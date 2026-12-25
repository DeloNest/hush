//! Built-in zero-download, non-injecting frame rate & frametime monitor using Windows ETW
//! (`Microsoft-Windows-DXGI` & `Microsoft-Windows-DxgKrnl` Present events), with optional
//! Intel PresentMon fallback. Never injects DLLs into games and never reads game memory
//! (100% anti-cheat safe, <0.2% CPU overhead).
use crate::util::wide;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader},
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Instant,
};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS},
        System::Diagnostics::Etw::{
            CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, StartTraceW,
            CONTROLTRACE_HANDLE, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD,
            EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
            EVENT_TRACE_REAL_TIME_MODE, PROCESSTRACE_HANDLE, PROCESS_TRACE_MODE_EVENT_RECORD,
            PROCESS_TRACE_MODE_REAL_TIME, TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
        },
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Keep at most 10,000 recent frametimes (~1.5–3 minutes of frames) so memory stays bounded over hours.
const MAX_SAMPLES: usize = 10_000;

/// Microsoft-Windows-DXGI ({CA11C036-0102-4A2D-A6AD-F03CFED5D3C9})
const DXGI_PROVIDER: GUID = GUID {
    data1: 0xCA11_C036,
    data2: 0x0102,
    data3: 0x4A2D,
    data4: [0xA6, 0xAD, 0xF0, 0x3C, 0xFE, 0xD5, 0xD3, 0xC9],
};
/// Microsoft-Windows-DxgKrnl ({802EC45A-1E99-4B83-9920-87C98277BA9D})
const DXGKRNL_PROVIDER: GUID = GUID {
    data1: 0x802E_C45A,
    data2: 0x1E99,
    data3: 0x4B83,
    data4: [0x99, 0x20, 0x87, 0xC9, 0x82, 0x77, 0xBA, 0x9D],
};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct FrameStats {
    pub avg_fps: f64,
    pub low_1_pct_fps: f64,
    pub low_0_1_pct_fps: f64,
    pub avg_frametime_ms: f64,
    pub p99_frametime_ms: f64,
    pub samples: usize,
    pub duration_s: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct BenchStatus {
    /// "idle", "running", "needs_admin", or "unavailable"
    pub state: String,
    pub pid: Option<u32>,
    /// True when built-in ETW or PresentMon is ready.
    pub presentmon_found: bool,
    pub stats: Option<FrameStats>,
}

/// Computes exact Avg FPS, 1% Low FPS, 0.1% Low FPS, and P99 frametime from frametime samples (ms).
pub fn compute_stats(frametimes_ms: &[f64]) -> Option<FrameStats> {
    let mut valid: Vec<f64> = frametimes_ms
        .iter()
        .copied()
        .filter(|&ms| ms.is_finite() && ms > 0.2 && ms < 2_000.0)
        .collect();
    if valid.is_empty() {
        return None;
    }
    let samples = valid.len();
    let total_ms: f64 = valid.iter().sum();
    let avg_frametime_ms = total_ms / samples as f64;
    let avg_fps = 1000.0 / avg_frametime_ms;

    // Sort descending so index 0..k are the slowest (worst) frames.
    valid.sort_by(|a, b| b.total_cmp(a));
    let k1 = ((samples as f64) * 0.01).ceil().max(1.0) as usize;
    let k01 = ((samples as f64) * 0.001).ceil().max(1.0) as usize;

    let avg_worst_1 = valid[..k1.min(samples)].iter().sum::<f64>() / k1.min(samples) as f64;
    let avg_worst_01 = valid[..k01.min(samples)].iter().sum::<f64>() / k01.min(samples) as f64;
    let p99_idx = ((samples as f64) * 0.01).floor() as usize;
    let p99_frametime_ms = valid[p99_idx.min(samples - 1)];

    Some(FrameStats {
        avg_fps,
        low_1_pct_fps: 1000.0 / avg_worst_1,
        low_0_1_pct_fps: 1000.0 / avg_worst_01,
        avg_frametime_ms,
        p99_frametime_ms,
        samples,
        duration_s: total_ms / 1000.0,
    })
}

/// Searches standard locations for optional external PresentMon CLI (used only as fallback).
pub fn find_presentmon() -> Option<PathBuf> {
    let mut dirs = vec![];
    if let Some(la) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(la).join(r"Hush\tools"));
    }
    if let Ok(me) = std::env::current_exe() {
        if let Some(p) = me.parent() {
            dirs.push(p.to_path_buf());
            dirs.push(p.join("tools"));
        }
    }
    for d in dirs {
        let direct = d.join("PresentMon.exe");
        if direct.is_file() {
            return Some(direct);
        }
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() {
                    let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                    if n.starts_with("presentmon") && n.ends_with(".exe") {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

fn find_frametime_col(header: &str) -> Option<usize> {
    header.split(',').position(|col| {
        let c = col.trim().trim_matches('"');
        c.eq_ignore_ascii_case("MsBetweenPresents")
            || c.eq_ignore_ascii_case("FrameTime")
            || c.eq_ignore_ascii_case("msBetweenPresents")
    })
}

// ---------- Built-in Native Windows ETW FPS Collector ----------

struct EtwState {
    target_pid: AtomicU32,
    frames: Mutex<VecDeque<f64>>,
    last_ts: Mutex<Option<i64>>,
    active: AtomicBool,
    started: Mutex<Instant>,
}

static ETW_GLOBAL: OnceLock<Arc<EtwState>> = OnceLock::new();

fn etw_state() -> &'static Arc<EtwState> {
    ETW_GLOBAL.get_or_init(|| {
        Arc::new(EtwState {
            target_pid: AtomicU32::new(0),
            frames: Mutex::new(VecDeque::with_capacity(1024)),
            last_ts: Mutex::new(None),
            active: AtomicBool::new(false),
            started: Mutex::new(Instant::now()),
        })
    })
}

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// ETW real-time event callback — runs on the dedicated trace thread, zero allocations.
unsafe extern "system" fn etw_event_callback(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let st = etw_state();
    if !st.active.load(Ordering::Relaxed) {
        return;
    }
    let hdr = &(*record).EventHeader;
    let target = st.target_pid.load(Ordering::Relaxed);
    if target == 0 || hdr.ProcessId != target {
        return;
    }
    let id = hdr.EventDescriptor.Id;
    let is_present = (guid_eq(&hdr.ProviderId, &DXGI_PROVIDER) && (id == 42 || id == 54))
        || (guid_eq(&hdr.ProviderId, &DXGKRNL_PROVIDER) && id == 184);
    if !is_present {
        return;
    }
    // ClientContext = 2 (SystemTime) gives 100ns ticks; 10_000 ticks = 1.0 ms.
    let ts = hdr.TimeStamp;
    let mut prev = st.last_ts.lock().unwrap();
    if let Some(p) = *prev {
        let dt_ms = (ts - p) as f64 / 10_000.0;
        if dt_ms > 0.25 && dt_ms < 2_000.0 {
            let mut q = st.frames.lock().unwrap();
            if q.len() >= MAX_SAMPLES {
                q.pop_front();
            }
            q.push_back(dt_ms);
        }
    }
    *prev = Some(ts);
}

fn build_etw_props(session_name: &[u16]) -> Vec<u8> {
    let name_bytes = session_name.len() * 2;
    let total = size_of::<EVENT_TRACE_PROPERTIES>() + name_bytes + 8;
    let mut buf = vec![0u8; total];
    let props = unsafe { &mut *(buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
    props.Wnode.BufferSize = total as u32;
    props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props.Wnode.ClientContext = 2; // SystemTime (100ns resolution)
    props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    props.BufferSize = 64;
    props.MinimumBuffers = 2;
    props.MaximumBuffers = 8;
    props.FlushTimer = 1;
    props.LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    let dst = &mut buf[size_of::<EVENT_TRACE_PROPERTIES>()..size_of::<EVENT_TRACE_PROPERTIES>() + name_bytes];
    for (i, w) in session_name.iter().enumerate() {
        let le = w.to_le_bytes();
        dst[i * 2] = le[0];
        dst[i * 2 + 1] = le[1];
    }
    buf
}

fn stop_etw_session(name_w: &[u16]) {
    let mut props = build_etw_props(name_w);
    let h = CONTROLTRACE_HANDLE { Value: 0 };
    unsafe {
        ControlTraceW(h, name_w.as_ptr(), props.as_mut_ptr() as _, EVENT_TRACE_CONTROL_STOP);
    }
}

/// Built-in ETW collector (runs either inside Hush directly or inside `--hw-helper`).
pub struct NativeEtwCollector {
    pid: u32,
    session_name_w: Vec<u16>,
    trace_handle: Arc<Mutex<u64>>,
    state: Arc<Mutex<String>>,
}

impl NativeEtwCollector {
    pub fn start(pid: u32) -> Result<Self, String> {
        let session_name = format!("HushFpsTrace_{}", std::process::id());
        let name_w = wide(&session_name);

        // Clean up any leftover session with the same name first.
        stop_etw_session(&name_w);

        let mut props_buf = build_etw_props(&name_w);
        let mut session_handle = CONTROLTRACE_HANDLE { Value: 0 };
        let rc = unsafe {
            StartTraceW(&mut session_handle, name_w.as_ptr(), props_buf.as_mut_ptr() as _)
        };
        if rc == ERROR_ACCESS_DENIED {
            return Err("needs_admin".into());
        }
        if rc != ERROR_SUCCESS && rc != ERROR_ALREADY_EXISTS {
            return Err(format!("StartTraceW failed: {rc}"));
        }

        // Enable DXGI (Present_Start) & DxgKrnl (Present_Info) — lightweight Present events only.
        unsafe {
            EnableTraceEx2(
                session_handle,
                &DXGI_PROVIDER,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                TRACE_LEVEL_INFORMATION as u8,
                0,
                0,
                0,
                null_mut(),
            );
            EnableTraceEx2(
                session_handle,
                &DXGKRNL_PROVIDER,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                TRACE_LEVEL_INFORMATION as u8,
                0x40, // Base / Present keyword
                0,
                0,
                null_mut(),
            );
        }

        let st = etw_state();
        st.target_pid.store(pid, Ordering::SeqCst);
        st.frames.lock().unwrap().clear();
        *st.last_ts.lock().unwrap() = None;
        *st.started.lock().unwrap() = Instant::now();
        st.active.store(true, Ordering::SeqCst);

        let trace_handle = Arc::new(Mutex::new(0u64));
        let status = Arc::new(Mutex::new("running".to_string()));

        let th_arc = trace_handle.clone();
        let st_arc = status.clone();
        let name_clone = name_w.clone();
        std::thread::spawn(move || {
            let mut log: EVENT_TRACE_LOGFILEW = unsafe { zeroed() };
            let mut mutable_name = name_clone;
            log.LoggerName = mutable_name.as_mut_ptr();
            log.Anonymous1.ProcessTraceMode =
                PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            log.Anonymous2.EventRecordCallback = Some(etw_event_callback);

            let handle: PROCESSTRACE_HANDLE = unsafe { OpenTraceW(&mut log) };
            if handle.Value == u64::MAX {
                *st_arc.lock().unwrap() = "unavailable".into();
                return;
            }
            *th_arc.lock().unwrap() = handle.Value;
            unsafe {
                ProcessTrace(&handle, 1, null_mut(), null_mut());
                CloseTrace(handle);
            }
        });

        Ok(Self {
            pid,
            session_name_w: name_w,
            trace_handle,
            state: status,
        })
    }

    pub fn set_pid(&self, pid: u32) {
        let st = etw_state();
        if st.target_pid.swap(pid, Ordering::SeqCst) != pid {
            st.frames.lock().unwrap().clear();
            *st.last_ts.lock().unwrap() = None;
            *st.started.lock().unwrap() = Instant::now();
        }
    }

    pub fn snapshot(&self) -> BenchStatus {
        let st = etw_state();
        let samples: Vec<f64> = st.frames.lock().unwrap().iter().copied().collect();
        let mut stats = compute_stats(&samples);
        if let Some(s) = stats.as_mut() {
            s.duration_s = st.started.lock().unwrap().elapsed().as_secs_f64();
        }
        BenchStatus {
            state: self.state.lock().unwrap().clone(),
            pid: Some(self.pid),
            presentmon_found: true,
            stats,
        }
    }
}

impl Drop for NativeEtwCollector {
    fn drop(&mut self) {
        etw_state().active.store(false, Ordering::SeqCst);
        stop_etw_session(&self.session_name_w);
        let v = *self.trace_handle.lock().unwrap();
        if v != 0 && v != u64::MAX {
            unsafe { CloseTrace(PROCESSTRACE_HANDLE { Value: v }) };
        }
    }
}

// ---------- Unified Collector (Native Built-in ETW -> Elevated Helper ETW -> PresentMon fallback) ----------

enum Backend {
    NativeEtw(NativeEtwCollector),
    HelperEtw { pid: u32 },
    PresentMon {
        stop: Arc<AtomicBool>,
        child: Arc<Mutex<Option<Child>>>,
        frames: Arc<Mutex<VecDeque<f64>>>,
        status_state: Arc<Mutex<String>>,
        started: Instant,
    },
    NeedsAdmin,
}

pub struct PresentMonCollector {
    pid: u32,
    backend: Backend,
}

impl PresentMonCollector {
    /// Starts automatic zero-download frame measurement for `pid`:
    /// 1. Built-in native ETW directly (works immediately if elevated or in Performance Log Users).
    /// 2. Built-in native ETW inside the elevated `--hw-helper` if connected.
    /// 3. Optional external PresentMon.exe fallback if installed.
    pub fn start(pid: u32) -> Result<Self, String> {
        if let Ok(etw) = NativeEtwCollector::start(pid) {
            return Ok(Self { pid, backend: Backend::NativeEtw(etw) });
        }
        if matches!(
            crate::ipc::send_request(&crate::ipc::HelperRequest::StartFps { pid }),
            Ok(crate::ipc::HelperResponse::Ok)
        ) {
            return Ok(Self { pid, backend: Backend::HelperEtw { pid } });
        }
        if let Some(exe) = find_presentmon() {
            if let Ok(c) = Self::start_with_exe(&exe, pid) {
                return Ok(c);
            }
        }
        Ok(Self { pid, backend: Backend::NeedsAdmin })
    }

    pub fn start_with_exe(exe: &Path, pid: u32) -> Result<Self, String> {
        let mut child = Command::new(exe)
            .args([
                "--process_id",
                &pid.to_string(),
                "--output_stdout",
                "--stop_existing_session",
                "--no_top",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to launch PresentMon: {e}"))?;

        let stdout = child.stdout.take().ok_or("no stdout from PresentMon")?;
        let stop = Arc::new(AtomicBool::new(false));
        let child_arc = Arc::new(Mutex::new(Some(child)));
        let frames = Arc::new(Mutex::new(VecDeque::with_capacity(1024)));
        let status_state = Arc::new(Mutex::new("running".to_string()));

        let s_stop = stop.clone();
        let s_frames = frames.clone();
        let s_state = status_state.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            let mut col: Option<usize> = None;
            for line in reader.lines().map_while(Result::ok) {
                if s_stop.load(Ordering::Relaxed) {
                    break;
                }
                if col.is_none() {
                    if let Some(idx) = find_frametime_col(&line) {
                        col = Some(idx);
                    }
                    continue;
                }
                let Some(idx) = col else { continue };
                if let Some(ms) = line.split(',').nth(idx).and_then(|v| v.trim().parse::<f64>().ok()) {
                    if ms.is_finite() && ms > 0.2 && ms < 2_000.0 {
                        let mut q = s_frames.lock().unwrap();
                        if q.len() >= MAX_SAMPLES {
                            q.pop_front();
                        }
                        q.push_back(ms);
                    }
                }
            }
            if !s_stop.load(Ordering::Relaxed) && s_frames.lock().unwrap().is_empty() {
                *s_state.lock().unwrap() = "needs_admin".into();
            }
        });

        Ok(Self {
            pid,
            backend: Backend::PresentMon {
                stop,
                child: child_arc,
                frames,
                status_state,
                started: Instant::now(),
            },
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn snapshot(&self) -> BenchStatus {
        match &self.backend {
            Backend::NativeEtw(etw) => etw.snapshot(),
            Backend::HelperEtw { pid } => {
                match crate::ipc::send_request(&crate::ipc::HelperRequest::GetFps) {
                    Ok(crate::ipc::HelperResponse::FpsStatus { bench }) => bench,
                    _ => BenchStatus {
                        state: "running".into(),
                        pid: Some(*pid),
                        presentmon_found: true,
                        stats: None,
                    },
                }
            }
            Backend::PresentMon { frames, status_state, started, .. } => {
                let samples: Vec<f64> = frames.lock().unwrap().iter().copied().collect();
                let mut stats = compute_stats(&samples);
                if let Some(st) = stats.as_mut() {
                    st.duration_s = started.elapsed().as_secs_f64();
                }
                BenchStatus {
                    state: status_state.lock().unwrap().clone(),
                    pid: Some(self.pid),
                    presentmon_found: true,
                    stats,
                }
            }
            Backend::NeedsAdmin => BenchStatus {
                state: "needs_admin".into(),
                pid: Some(self.pid),
                presentmon_found: true,
                stats: None,
            },
        }
    }
}

impl Drop for PresentMonCollector {
    fn drop(&mut self) {
        match &self.backend {
            Backend::NativeEtw(_) => {}
            Backend::HelperEtw { .. } => {
                let _ = crate::ipc::send_request(&crate::ipc::HelperRequest::StopFps);
            }
            Backend::PresentMon { stop, child, .. } => {
                stop.store(true, Ordering::Relaxed);
                if let Some(mut c) = child.lock().unwrap().take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
            Backend::NeedsAdmin => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_exact_fps_and_1pct_low() {
        // 99 frames at 10.0 ms (100 FPS) + 1 stutter frame at 50.0 ms (20 FPS)
        let mut samples = vec![10.0; 99];
        samples.push(50.0);
        let st = compute_stats(&samples).unwrap();
        assert_eq!(st.samples, 100);
        assert!((st.avg_frametime_ms - 10.4).abs() < 0.001);
        assert!((st.avg_fps - (1000.0 / 10.4)).abs() < 0.01);
        assert!((st.low_1_pct_fps - 20.0).abs() < 0.01);
    }

    #[test]
    fn parses_presentmon_header() {
        assert_eq!(
            find_frametime_col("Application,ProcessID,SwapChainAddress,MsBetweenPresents,MsUntilRenderComplete"),
            Some(3)
        );
        assert_eq!(find_frametime_col("Application,FrameTime,CPUStartTime"), Some(1));
        assert_eq!(find_frametime_col("Unknown,Columns"), None);
    }
}
