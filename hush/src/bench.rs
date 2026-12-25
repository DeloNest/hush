//! Non-injecting frame rate & frametime benchmarking via Intel PresentMon (ETW).
//! Never injects DLLs into games and never reads game memory (anti-cheat safe).
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Keep at most 10,000 recent frametimes (~1.5–3 minutes of frames) so memory stays bounded over hours.
const MAX_SAMPLES: usize = 10_000;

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

#[derive(Serialize, Clone, Debug, Default)]
pub struct BenchStatus {
    /// "idle", "running", "unavailable", or "needs_admin"
    pub state: String,
    pub pid: Option<u32>,
    pub presentmon_found: bool,
    pub stats: Option<FrameStats>,
}

/// Computes exact Avg FPS, 1% Low FPS, 0.1% Low FPS, and P99 frametime from frametime samples (ms).
pub fn compute_stats(frametimes_ms: &[f64]) -> Option<FrameStats> {
    let mut valid: Vec<f64> = frametimes_ms.iter().copied().filter(|&ms| ms.is_finite() && ms > 0.05 && ms < 10_000.0).collect();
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

/// Searches standard locations for Intel PresentMon CLI (`PresentMon.exe` or `PresentMon-*-x64.exe`).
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
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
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
        c.eq_ignore_ascii_case("MsBetweenPresents") || c.eq_ignore_ascii_case("FrameTime") || c.eq_ignore_ascii_case("msBetweenPresents")
    })
}

pub struct PresentMonCollector {
    pid: u32,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    frames: Arc<Mutex<VecDeque<f64>>>,
    status_state: Arc<Mutex<String>>,
    started: Instant,
}

impl PresentMonCollector {
    pub fn start(pid: u32) -> Result<Self, String> {
        let exe = find_presentmon().ok_or_else(|| "PresentMon not installed".to_string())?;
        Self::start_with_exe(&exe, pid)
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
                    if ms.is_finite() && ms > 0.05 && ms < 10_000.0 {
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
            stop,
            child: child_arc,
            frames,
            status_state,
            started: Instant::now(),
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn snapshot(&self) -> BenchStatus {
        let samples: Vec<f64> = self.frames.lock().unwrap().iter().copied().collect();
        let mut stats = compute_stats(&samples);
        if let Some(st) = stats.as_mut() {
            st.duration_s = self.started.elapsed().as_secs_f64();
        }
        BenchStatus {
            state: self.status_state.lock().unwrap().clone(),
            pid: Some(self.pid),
            presentmon_found: true,
            stats,
        }
    }
}

impl Drop for PresentMonCollector {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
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
        // Total = 990 + 50 = 1040 ms -> avg = 10.4 ms -> avg_fps ≈ 96.15
        assert!((st.avg_frametime_ms - 10.4).abs() < 0.001);
        assert!((st.avg_fps - (1000.0 / 10.4)).abs() < 0.01);
        // Worst 1% is the single 50.0 ms frame -> 1% low = 20.0 FPS
        assert!((st.low_1_pct_fps - 20.0).abs() < 0.01);
    }

    #[test]
    fn parses_presentmon_header() {
        assert_eq!(find_frametime_col("Application,ProcessID,SwapChainAddress,MsBetweenPresents,MsUntilRenderComplete"), Some(3));
        assert_eq!(find_frametime_col("Application,FrameTime,CPUStartTime"), Some(1));
        assert_eq!(find_frametime_col("Unknown,Columns"), None);
    }
}
