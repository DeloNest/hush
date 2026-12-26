//! Game sessions: notices a game, eases everything around it, and puts it all back afterwards.
use crate::{list, log, notify, settings, tray_state, GameList, Settings};
use hush::{
    games::{self, Library},
    guard::{self, Intent},
    journal::{self, Journal},
    power,
    procs::{self, Proc},
    perf::{self, Limit, Sample, Sampler},
    throttle, tweaks,
    util::*,
    window,
};
use serde::Serialize;
use std::{
    collections::HashSet,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Serialize)]
pub struct Running {
    pub pid: u32,
    pub name: String,
    pub exe: String,
}

#[derive(Default)]
pub struct St {
    pub manual: bool,
    pub games: Vec<Running>,
    pub j: Journal,
    grace: Option<Instant>,
    /// Games the user stopped the boost for; ignored until they exit.
    snoozed: Vec<u32>,
    failed: HashSet<u32>,
    /// Background app names safely closed in Max/Close mode during this session.
    pub closed: Vec<String>,
    fullscreen: Option<(u32, u32)>,
    /// A game started from Hush: boosted before it even appears.
    pub launched: Option<Launched>,
}

pub struct Launched {
    pub name: String,
    /// Game folder (lower case, trailing backslash) or exe path.
    pub key: String,
    at: Instant,
    pub seen: bool,
}

#[derive(Default)]
pub struct SessionTrack {
    pub max_gpu_temp_c: Option<u32>,
    pub max_cpu_temp_c: Option<f64>,
    pub thermal_events: u32,
}

#[derive(Default)]
pub struct Engine {
    pub st: Mutex<St>,
    pub lib: Mutex<Library>,
    lib_at: Mutex<Option<Instant>>,
    pub scanning: std::sync::atomic::AtomicBool,
    pub perf: Mutex<Perf>,
    pub bench: Mutex<Option<hush::bench::PresentMonCollector>>,
    pub watchdog: std::sync::atomic::AtomicBool,
    pub thermal: Mutex<hush::watchdog::ThermalMonitor>,
    pub autopilot: Mutex<hush::autopilot::AutoPilot>,
    pub session_mono: Mutex<Option<Instant>>,
    pub gpu_caps: std::sync::OnceLock<hush::gpu::GpuCapabilities>,
    pub hw_helper_touched: std::sync::atomic::AtomicBool,
    pub track: Mutex<SessionTrack>,
}

/// Live measurements during a game, and totals for the summary at the end.
#[derive(Default)]
pub struct Perf {
    pub view: Option<PerfView>,
    window: Vec<Sample>,
    counts: std::collections::HashMap<Limit, u32>,
    gpu: f64,
    core: f64,
    n: u32,
}
#[derive(Serialize, Clone)]
pub struct PerfView {
    pub limit: Limit,
    #[serde(flatten)]
    pub s: Sample,
}

fn limit_name(l: Limit) -> &'static str {
    match l {
        Limit::Gpu => "كرت الشاشة",
        Limit::Cpu => "المعالج",
        Limit::Throttle => "حرارة المعالج أو حد الطاقة",
        Limit::Vram => "ذاكرة كرت الشاشة",
        Limit::Ram => "ذاكرة الجهاز",
        Limit::Headroom => "لا شيء، والكرت فيه مجال لجودة أعلى",
        Limit::None | Limit::Idle => "لا شيء، توازن جيد",
    }
}

/// One line for the activity log, then the totals start over.
fn perf_summary(app: &AppHandle) -> Option<String> {
    let p = std::mem::take(&mut *engine(app).perf.lock().unwrap());
    if p.n < 5 {
        return None;
    }
    let top = p.counts.iter().filter(|(l, _)| **l != Limit::Idle).max_by_key(|(_, c)| **c).map(|(l, _)| *l)?;
    Some(format!("خلال اللعب: كرت الشاشة {:.0}% وأنشط نواة {:.0}% في المتوسط. أكثر ما حدّ الأداء: {}.", p.gpu / p.n as f64, p.core / p.n as f64, limit_name(top)))
}

/// How long a launcher may take (updates, sign-in) before the game itself shows up.
const LAUNCH_WAIT: Duration = Duration::from_secs(300);

/// Seconds to wait after the last game closes, in case it restarts or hands over to another exe.
const GRACE: Duration = Duration::from_secs(15);

/// Apps that often go full screen but are not games.
const NOT_GAMES: &[&str] = &[
    "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe", "vlc.exe", "mpc-hc64.exe", "mpc-hc.exe", "mpc-be64.exe",
    "potplayermini64.exe", "potplayer64.exe", "mpv.exe", "wmplayer.exe", "microsoft.media.player.exe", "applicationframehost.exe", "powerpnt.exe",
    "code.exe", "windowsterminal.exe", "mstsc.exe", "msrdc.exe", "vmconnect.exe", "vmware.exe", "virtualboxvm.exe", "spotify.exe", "zoom.exe",
    "ms-teams.exe", "acrobat.exe", "acrord32.exe", "photos.exe", "microsoft.photos.exe", "video.ui.exe", "netflix.exe", "kodi.exe", "plex.exe",
    "parsecd.exe", "moonlight.exe", "sunshine.exe", "obs64.exe", "davinci resolve.exe", "resolve.exe", "premiere pro.exe", "afterfx.exe", "blender.exe",
];

pub fn engine(app: &AppHandle) -> tauri::State<'_, Engine> {
    app.state::<Engine>()
}

/// Looks for games in the background, at most every ten minutes unless forced.
pub fn library(app: &AppHandle, force: bool) {
    use std::sync::atomic::Ordering;
    let e = engine(app);
    let mut at = e.lib_at.lock().unwrap();
    if !(force || at.is_none_or(|t| t.elapsed() > Duration::from_secs(600))) || e.scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    *at = Some(Instant::now());
    drop(at);
    let a = app.clone();
    let _ = a.emit("changed", ());
    std::thread::spawn(move || {
        let l = games::discover();
        let e = engine(&a);
        *e.lib.lock().unwrap() = l;
        e.scanning.store(false, Ordering::SeqCst);
        let _ = a.emit("changed", ());
    });
}

/// Starts a game and turns game mode on right away.
pub fn play(app: &AppHandle, name: &str, key: &str, l: &games::Launch) -> Res<()> {
    games::start(l)?;
    let e = engine(app);
    let mut st = e.st.lock().unwrap();
    st.launched = Some(Launched { name: name.into(), key: key.into(), at: Instant::now(), seen: false });
    st.snoozed.clear();
    drop(st);
    tick(app);
    Ok(())
}

/// Folders Hush must never touch: every game folder, plus custom games' folders.
pub fn game_dirs(lib: &Library, gl: &GameList) -> Vec<String> {
    let mut d = lib.dirs();
    for c in &gl.custom {
        if let Some(p) = Path::new(&c.path).parent() {
            d.push(dir_key(p));
        }
    }
    d
}

pub fn detect(procs: &[Proc], lib: &Library, gl: &GameList) -> Vec<Running> {
    let mut out = vec![];
    for p in procs {
        let Some(path) = &p.path else { continue };
        let key = path_key(path);
        if gl.excluded.iter().any(|x| key == *x || (x.ends_with('\\') && key.starts_with(x.as_str()))) {
            continue;
        }
        let name = if let Some(c) = gl.custom.iter().find(|c| path_key(Path::new(&c.path)) == key) {
            c.name.clone()
        } else if let Some(g) = lib.find(path).filter(|_| !games::is_helper(&p.lname())) {
            g.name
        } else {
            continue;
        };
        out.push(Running { pid: p.pid, name, exe: path.to_string_lossy().into() });
    }
    out
}

/// Safely closes non-system background apps in `max_close` mode, respecting `keep_running`,
/// active games, game folders, and all Windows/driver/launcher/anti-cheat protections.
fn close_bg(st: &mut St, procs: &[Proc], s: &Settings, dirs: &[String]) -> usize {
    if s.boost_mode != "max_close" {
        return 0;
    }
    let active_pids: Vec<u32> = st.games.iter().map(|g| g.pid).collect();
    let mut closed_now = 0usize;
    for p in procs {
        if st.failed.contains(&p.pid) {
            continue;
        }
        if !guard::is_closable_user_app(p, dirs, &active_pids) {
            continue;
        }
        if s.keep_running.iter().any(|k| k.eq_ignore_ascii_case(&p.lname())) {
            continue;
        }
        match guard::close_background_app(p, &s.keep_running, dirs, &active_pids) {
            Ok(()) => {
                closed_now += 1;
                let pretty = p
                    .path
                    .as_deref()
                    .map(crate::pretty_name)
                    .unwrap_or_else(|| p.name.clone());
                if !st.closed.iter().any(|x| x.eq_ignore_ascii_case(&pretty)) {
                    st.closed.push(pretty);
                }
            }
            Err(_) => {
                st.failed.insert(p.pid);
            }
        }
    }
    closed_now
}

/// Cleanly shuts down idle Windows Subsystem for Android (`VmmemWSA`, often 3–4 GB RAM)
/// in `max_close` mode using Microsoft's official `WsaClient.exe /shutdown` command.
fn shutdown_idle_wsa(procs: &[Proc], s: &Settings) -> bool {
    if s.boost_mode != "max_close" {
        return false;
    }
    if s.keep_running.iter().any(|k| k.eq_ignore_ascii_case("wsaclient.exe") || k.eq_ignore_ascii_case("vmmemwsa")) {
        return false;
    }
    let wsa_running = procs.iter().any(|p| {
        let l = p.lname();
        l == "vmmemwsa" || l == "wsaclient.exe"
    });
    if !wsa_running {
        return false;
    }
    // Only shut down WSA if no visible Android app window (`WsaClient`) is currently open.
    let vis = hush::window::visible_window_pids();
    let user_using_android = procs.iter().any(|p| p.lname() == "wsaclient.exe" && vis.contains(&p.pid));
    if user_using_android {
        return false;
    }
    use std::os::windows::process::CommandExt;
    std::process::Command::new("WsaClient.exe")
        .arg("/shutdown")
        .creation_flags(0x0800_0000)
        .spawn()
        .is_ok()
}

fn ease(st: &mut St, procs: &[Proc], s: &Settings, dirs: &[String]) -> usize {
    if !s.throttle {
        return 0;
    }
    let broad_max = s.boost_mode == "max_close";
    let allowed = |n: &str| {
        if s.keep_running.iter().any(|k| k.eq_ignore_ascii_case(n)) {
            return false;
        }
        broad_max
            || throttle::category_of(n).is_some_and(|c| s.cats.iter().any(|x| x == c))
            || s.extra.iter().any(|x| x == n)
    };
    let mut fresh = vec![];
    for p in procs {
        if st.failed.contains(&p.pid) || st.j.throttled.iter().any(|e| e.pid == p.pid) || !allowed(&p.lname()) {
            continue;
        }
        let r = guard::open(p, Intent::Throttle, &allowed, dirs).and_then(|h| {
            let path = p.path.as_ref().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
            throttle::prepare(&h, &p.name, &path, p.pid).map(|e| (h, e))
        });
        match r {
            Ok(x) => fresh.push(x),
            Err(_) => {
                st.failed.insert(p.pid);
            }
        }
    }
    if fresh.is_empty() {
        return 0;
    }
    // On disk before anything changes.
    st.j.throttled.extend(fresh.iter().map(|(_, e)| e.clone()));
    let _ = journal::save(&st.j);
    let mut n = 0;
    for (h, e) in &fresh {
        if throttle::apply(h, e).is_ok() {
            n += 1;
        } else {
            st.j.throttled.retain(|x| !(x.pid == e.pid && x.created == e.created));
            st.failed.insert(e.pid);
        }
    }
    if n != fresh.len() {
        let _ = journal::save(&st.j);
    }
    n
}

/// Puts back everything in a journal. Returns how many apps were restored.
fn undo(j: &Journal) -> usize {
    hush::watchdog::restore_journal(j)
}

/// Spawns the standalone crash-recovery watchdog once per process lifetime.
fn ensure_watchdog(app: &AppHandle) {
    use std::os::windows::process::CommandExt;
    use std::sync::atomic::Ordering;
    let e = engine(app);
    if e.watchdog.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Ok(me) = std::env::current_exe() {
        let _ = std::process::Command::new(me)
            .args(["--boost-watchdog", &std::process::id().to_string()])
            .creation_flags(0x0800_0000)
            .spawn();
    }
}

fn label(st: &St) -> String {
    let mut names: Vec<&str> = st.games.iter().map(|g| g.name.as_str()).collect();
    names.dedup();
    if names.is_empty() {
        match &st.launched {
            Some(l) => l.name.clone(),
            None => "تفعيل يدوي".into(),
        }
    } else {
        names.join("، ")
    }
}

fn start(app: &AppHandle, st: &mut St, procs: &[Proc], s: &Settings, dirs: &[String]) {
    st.j = Journal { active: true, started: now(), ..Default::default() };
    st.failed.clear();
    st.grace = None;
    if let Err(e) = journal::save(&st.j) {
        log(app, "warn", &format!("تعذّر حفظ سجل الاسترجاع، فلم نفعّل وضع اللعب: {e}"));
        st.j = Journal::default();
        return;
    }
    ensure_watchdog(app);
    let profile = st.games.first().map(|g| hush::profiles::get(Path::new(&g.exe))).unwrap_or_default();
    let (ac, _) = power::ac();
    let mut powered = false;
    if s.power && (ac || s.battery) && profile.power != hush::profiles::PowerTarget::None {
        let res = match profile.power {
            hush::profiles::PowerTarget::HighPerformance => power::boost_high_performance(),
            hush::profiles::PowerTarget::OverlayBest => power::boost(),
            hush::profiles::PowerTarget::None => Ok(None),
        };
        match res {
            Ok(Some(saved)) => {
                st.j.power = Some(saved);
                let _ = journal::save(&st.j);
                powered = true;
            }
            Ok(None) => {}
            Err(e) => log(app, "warn", &format!("لم نغيّر وضع الطاقة: {e}")),
        }
    }
    // One-shot graceful close at session start in Max mode + clean shutdown of idle WSA (frees ~3.5 GB RAM).
    let closed_n = close_bg(st, procs, s, dirs);
    if shutdown_idle_wsa(procs, s) {
        log(app, "info", "أوقفنا محاكي أندرويد في الخلفية (WSA) بأمان لتحرير الذاكرة أثناء اللعب.");
    }
    let n = if profile.throttle_bg { ease(st, procs, s, dirs) } else { 0 };
    // Hard anti-cheat safety: NEVER open a handle to a game process if ANY anti-cheat is detected in folder OR running in Windows!
    let ac_active = profile.monitor_only || hush::hardware::anti_cheat_running(procs);
    if !ac_active && profile.priority != hush::profiles::GamePriority::Default {
        for g in &st.games {
            let gp = Path::new(&g.exe);
            if let Some(pr) = procs.iter().find(|p| p.pid == g.pid) {
                if let Ok(h) = guard::open_game_priority(pr, gp) {
                    if let Ok(created) = guard::created(&h) {
                        if let Ok(orig) = guard::apply_game_priority(&h, profile.priority) {
                            st.j.game_priorities.push(journal::GamePriorityEntry {
                                pid: pr.pid,
                                name: pr.name.clone(),
                                created,
                                orig_prior: orig,
                            });
                            let _ = journal::save(&st.j);
                        }
                    }
                }
            }
        }
    }
    // Apply GPU profile (Afterburner slot or factory-bounded NVML preset) when configured.
    if !profile.monitor_only && (profile.gpu_profile.is_some() || profile.gpu_mode != hush::gpu::GpuMode::Stock) {
        match hush::gpu::apply(profile.gpu_mode, profile.gpu_profile, profile.afterburner_restore_slot, procs) {
            Ok(Some(saved_gpu)) => {
                st.j.gpu = Some(saved_gpu);
                let _ = journal::save(&st.j);
                log(app, "info", "طُبّق بروفايل كرت الشاشة لهذه الجلسة (سيُرجع تلقائياً بعد اللعب)");
            }
            Ok(None) => {}
            Err(e) => log(app, "warn", &format!("لم يُطبّق بروفايل كرت الشاشة: {e}")),
        }
    }
    // Apply FanControl profile if configured for this game.
    if let Some(cfg) = profile.fan_profile.as_deref() {
        if let Some(exe) = hush::fans::find_fancontrol() {
            if hush::fans::apply_fancontrol(&exe, cfg).is_ok() {
                st.j.fan = Some(hush::fans::SavedFan {
                    fancontrol_restore_config: Some("default.json".into()),
                });
                let _ = journal::save(&st.j);
                log(app, "info", &format!("طُبّق بروفايل المراوح ({cfg}) لهذه الجلسة"));
            }
        }
    }
    for g in &st.games {
        if let Ok(true) = tweaks::gpu_for(Path::new(&g.exe)) {
            log(app, "info", &format!("اخترنا كرت الشاشة الأقوى لـ {}", g.name));
        }
    }
    let what = match (powered, closed_n, n) {
        (true, c @ 1.., _) => format!("رفعنا وضع الطاقة وأغلقنا {c} تطبيقاً في الخلفية بأمان (الوضع الأقصى)."),
        (false, c @ 1.., _) => format!("أغلقنا {c} تطبيقاً في الخلفية بأمان (الوضع الأقصى)."),
        (true, 0, 0) => "رفعنا وضع الطاقة.".to_string(),
        (true, 0, n) => format!("رفعنا وضع الطاقة وخففنا {n} عملية في الخلفية."),
        (false, 0, 0) => "لا يوجد ما يحتاج تخفيفاً الآن.".to_string(),
        (false, 0, n) => format!("خففنا {n} عملية في الخلفية."),
    };
    let l = label(st);
    log(app, "ok", &format!("بدأ وضع اللعب: {l}. {what}"));
    notify(app, &format!("وضع اللعب يعمل · {l}"), &what);
}

fn stop(app: &AppHandle, st: &mut St, why: &str) {
    let dur_s = now().saturating_sub(st.j.started);
    let mins = dur_s / 60;
    let l = label(st);
    let primary_exe = st.games.first().map(|g| g.exe.clone());
    let n = undo(&st.j);
    let _ = journal::clear();
    st.j = Journal::default();
    st.manual = false;
    st.grace = None;
    st.failed.clear();
    st.closed.clear();
    log(app, "info", &format!("{why}: {l}. المدة {mins} دقيقة، وأعدنا {n} عملية ووضع الطاقة كما كانت."));
    if let Some(s) = perf_summary(app) {
        log(app, "info", &s);
    }
    // Save post-game session report & log comparison against previous session.
    let e = engine(app);
    e.autopilot.lock().unwrap().reset();
    e.hw_helper_touched.store(false, std::sync::atomic::Ordering::SeqCst);
    *e.session_mono.lock().unwrap() = None;
    let _ = hush::ipc::send_request(&hush::ipc::HelperRequest::RevertAll);
    let tr = std::mem::take(&mut *e.track.lock().unwrap());
    let bench_stats = e.bench.lock().unwrap().as_ref().and_then(|c| c.snapshot().stats);
    if let Some(exe) = primary_exe {
        let mut prof = hush::profiles::get(Path::new(&exe));
        let prev = prof.last_report.clone();
        let cur = hush::profiles::SessionReport {
            timestamp: now(),
            duration_s: dur_s,
            avg_fps: bench_stats.as_ref().map(|s| s.avg_fps),
            low_1_pct_fps: bench_stats.as_ref().map(|s| s.low_1_pct_fps),
            max_gpu_temp_c: tr.max_gpu_temp_c,
            max_cpu_temp_c: tr.max_cpu_temp_c,
            thermal_events: tr.thermal_events,
            mode: settings().boost_mode,
        };
        let summary = hush::advisor::format_post_game(&cur, prev.as_ref());
        log(app, "info", &format!("تقرير ما بعد اللعب ({l}): {summary}"));
        if prev.as_ref().is_some_and(|p| p.avg_fps.is_some()) {
            prof.prev_report = prev;
        }
        prof.last_report = Some(cur);
        let _ = hush::profiles::save(Path::new(&exe), prof);
    }
}

/// After a crash or a shutdown in the middle of a session.
pub fn recover(app: &AppHandle) {
    let j = journal::load();
    if j.active || !j.throttled.is_empty() || j.power.is_some() {
        let n = undo(&j);
        let _ = journal::clear();
        log(app, "warn", &format!("أُغلق Hush أثناء جلسة لعب، فأعدنا الإعدادات كما كانت ({n} عملية ووضع الطاقة)."));
    }
}

/// Applies a newly selected boost mode immediately — even mid-game!
pub fn apply_live_mode(app: &AppHandle) {
    let s = settings();
    let gl = list();
    let procs = procs::snapshot();
    let e = engine(app);
    let dirs = {
        let lib = e.lib.lock().unwrap();
        game_dirs(&lib, &gl)
    };
    let mut st = e.st.lock().unwrap();
    if !st.j.active {
        return;
    }
    st.failed.clear();
    if s.boost_mode == "max_close" {
        let c = close_bg(&mut st, &procs, &s, &dirs);
        let wsa = shutdown_idle_wsa(&procs, &s);
        let n = ease(&mut st, &procs, &s, &dirs);
        if c > 0 || n > 0 || wsa {
            let extra_wsa = if wsa { " وأُوقف محاكي أندرويد (WSA)" } else { "" };
            log(app, "ok", &format!("تم الترقية للوضع الأقصى أثناء اللعب: أُغلق {c} تطبيقاً وخُففت {n} عملية بالخلفية{extra_wsa}."));
        }
    } else {
        let n = ease(&mut st, &procs, &s, &dirs);
        if n > 0 {
            log(app, "info", &format!("تم التبديل أثناء اللعب: خُففت {n} عملية في الخلفية."));
        }
    }
    drop(st);
    changed(app);
}

pub fn set_manual(app: &AppHandle, on: bool) {
    let e = engine(app);
    let mut st = e.st.lock().unwrap();
    if on {
        st.manual = true;
        st.snoozed.clear();
        drop(st);
        tick(app);
    } else if st.j.active {
        st.snoozed = st.games.iter().map(|g| g.pid).collect();
        st.launched = None;
        stop(app, &mut st, "أوقفت وضع اللعب");
        st.games.clear();
        drop(st);
        changed(app);
    }
}

/// Immediately stops any active boost session, restores journaled processes & power plan.
pub fn emergency_revert(app: &AppHandle, why: &str) {
    let e = engine(app);
    let mut st = e.st.lock().unwrap();
    if st.j.active {
        st.snoozed = st.games.iter().map(|g| g.pid).collect();
        st.launched = None;
        stop(app, &mut st, why);
        st.games.clear();
    } else {
        let j = journal::load();
        if j.active || !j.throttled.is_empty() || j.power.is_some() {
            let _ = undo(&j);
            let _ = journal::clear();
        }
    }
    drop(st);
    e.thermal.lock().unwrap().reset();
    e.autopilot.lock().unwrap().reset();
    e.hw_helper_touched.store(false, std::sync::atomic::Ordering::SeqCst);
    *e.session_mono.lock().unwrap() = None;
    let _ = hush::ipc::send_request(&hush::ipc::HelperRequest::RevertAll);
    *e.bench.lock().unwrap() = None;
    changed(app);
}

/// Called on quit or before auto-update: never leave Windows boosted or `--hw-helper` locking the exe.
pub fn shutdown(app: &AppHandle) {
    let e = engine(app);
    let mut st = e.st.lock().unwrap();
    if st.j.active {
        stop(app, &mut st, "أُغلق Hush، فأنهينا وضع اللعب");
    }
    drop(st);
    let _ = hush::ipc::send_request(&hush::ipc::HelperRequest::Shutdown);
}

fn changed(app: &AppHandle) {
    let (active, l) = {
        let e = engine(app);
        let st = e.st.lock().unwrap();
        (st.j.active, label(&st))
    };
    tray_state(app, active, &l);
    let _ = app.emit("changed", ());
}

pub fn tick(app: &AppHandle) {
    library(app, false);
    let s = settings();
    let gl = list();
    let procs = procs::snapshot();
    let e = engine(app);
    let (found, dirs) = {
        let lib = e.lib.lock().unwrap();
        (detect(&procs, &lib, &gl), game_dirs(&lib, &gl))
    };
    let mut st = e.st.lock().unwrap();
    st.snoozed.retain(|pid| procs.iter().any(|p| p.pid == *pid));
    let mut found: Vec<Running> = found.into_iter().filter(|g| !st.snoozed.contains(&g.pid)).collect();
    // A game started from Hush counts as running once anything from its folder runs.
    let mut launched_live = false;
    if let Some(l) = &st.launched {
        for p in &procs {
            let Some(path) = &p.path else { continue };
            let k = path_key(path);
            if (k == l.key || (l.key.ends_with('\\') && k.starts_with(&l.key))) && !games::is_helper(&p.lname()) && !found.iter().any(|g| g.pid == p.pid) {
                found.push(Running { pid: p.pid, name: l.name.clone(), exe: path.to_string_lossy().into() });
            }
        }
        launched_live = found.iter().any(|g| {
            let k = path_key(Path::new(&g.exe));
            k == l.key || (l.key.ends_with('\\') && k.starts_with(&l.key))
        });
    }
    if let Some(l) = st.launched.as_mut() {
        if launched_live {
            l.seen = true;
        } else if l.seen || l.at.elapsed() > LAUNCH_WAIT {
            st.launched = None;
        }
    }
    let before = (st.j.active, st.games.iter().map(|g| g.pid).collect::<Vec<_>>(), st.j.throttled.len());
    let want = st.manual || st.launched.is_some() || (s.auto && !found.is_empty());
    if want {
        st.grace = None;
        st.games = found.clone();
        if !st.j.active {
            start(app, &mut st, &procs, &s, &dirs);
        } else {
            // Background apps that started during the game.
            let alive: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
            let n = st.j.throttled.len();
            st.j.throttled.retain(|x| alive.contains(&x.pid));
            st.failed.retain(|p| alive.contains(p));
            if st.j.throttled.len() != n {
                let _ = journal::save(&st.j);
            }
            // Never re-close apps the user intentionally opens via Alt+Tab mid-game; only ease them gently.
            ease(&mut st, &procs, &s, &dirs);
            // Unplugged during the game.
            if st.j.power.is_some() && !s.battery && !power::ac().0 {
                if let Some(pw) = st.j.power.take() {
                    let _ = power::restore(&pw);
                    let _ = journal::save(&st.j);
                    log(app, "info", "فُصل الشاحن، فأعدنا وضع الطاقة لحماية البطارية.");
                }
            }
        }
    } else if st.j.active {
        match st.grace {
            None => st.grace = Some(Instant::now()),
            Some(t) if t.elapsed() >= GRACE => {
                stop(app, &mut st, "انتهى وضع اللعب");
                st.games.clear();
            }
            _ => {}
        }
    } else {
        st.games.clear();
    }
    if s.suggest && found.is_empty() {
        suggest(app, &mut st, &procs, &gl);
    }
    let after = (st.j.active, st.games.iter().map(|g| g.pid).collect::<Vec<_>>(), st.j.throttled.len());
    drop(st);
    if before != after {
        changed(app);
    }
}

/// A program that has covered the whole screen for about 20 seconds may be a game we do not know.
fn suggest(app: &AppHandle, st: &mut St, procs: &[Proc], gl: &GameList) {
    let Some(pid) = window::fullscreen_pid() else {
        st.fullscreen = None;
        return;
    };
    let count = match st.fullscreen {
        Some((p, c)) if p == pid => c + 1,
        _ => 1,
    };
    st.fullscreen = Some((pid, count));
    if count != 10 {
        return;
    }
    let Some(p) = procs.iter().find(|p| p.pid == pid) else { return };
    let Some(path) = &p.path else { return };
    let key = path_key(path);
    let lname = p.lname();
    let windir = dir_key(Path::new(&std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())));
    let known = gl.custom.iter().chain(&gl.suggested).any(|c| path_key(Path::new(&c.path)) == key) || gl.dismissed.contains(&key) || gl.excluded.iter().any(|x| key == *x || (x.ends_with('\\') && key.starts_with(x.as_str())));
    if known || key.starts_with(&windir) || guard::protected(&lname) || NOT_GAMES.contains(&lname.as_str()) || pid == std::process::id() || key.contains("\\appdata\\local\\temp\\") || key.contains("\\downloads\\") {
        return;
    }
    let name = crate::pretty_name(path);
    if crate::edit_list(|l| l.suggested.push(crate::Custom { path: path.to_string_lossy().into(), name: name.clone() })).is_ok() {
        log(app, "info", &format!("يبدو أن {name} لعبة. أضفها من صفحة الألعاب ليعمل وضع اللعب معها."));
        notify(app, &format!("هل {name} لعبة؟"), "افتح Hush وأضفها ليعمل وضع اللعب معها تلقائياً.");
        let _ = app.emit("changed", ());
    }
}

pub fn run(app: AppHandle) {
    std::thread::spawn(move || {
        // Counter handles stay on this thread; they exist only while a game runs.
        let mut sampler: Option<Sampler> = None;
        let mut n = 0u32;
        loop {
            tick(&app);
            // Cleanup is checked about once a minute.
            if n % 30 == 0 {
                crate::auto_clean(&app);
            }
            n = n.wrapping_add(1);
            let (active, pids, names) = {
                let e = engine(&app);
                let st = e.st.lock().unwrap();
                let names = st.games.iter().filter_map(|g| Path::new(&g.exe).file_stem().map(|s| s.to_string_lossy().to_lowercase())).collect::<Vec<_>>();
                (st.j.active, st.games.iter().map(|g| g.pid).collect::<Vec<_>>(), names)
            };
            if !active {
                sampler = None;
                let e = engine(&app);
                *e.bench.lock().unwrap() = None;
                e.thermal.lock().unwrap().reset();
                e.autopilot.lock().unwrap().reset();
                *e.session_mono.lock().unwrap() = None;
            } else {
                // Thermal & sensor-loss fail-safe check (GPU 83° warn / 85° revert, CPU 90° revert).
                let t = app.state::<crate::SensorsState>().0.lock().unwrap().sample();
                {
                    let e = engine(&app);
                    let mut tr = e.track.lock().unwrap();
                    if let Some(gt) = t.gpu.temp_c {
                        tr.max_gpu_temp_c = Some(tr.max_gpu_temp_c.map_or(gt, |m| m.max(gt)));
                    }
                    if let Some(ct) = t.cpu.temp_c {
                        tr.max_cpu_temp_c = Some(tr.max_cpu_temp_c.map_or(ct, |m| m.max(ct)));
                    }
                }
                let action = engine(&app).thermal.lock().unwrap().check(&t);
                match action {
                    hush::watchdog::ThermalAction::Ok => {}
                    hush::watchdog::ThermalAction::WarnGpuHot(gt) => {
                        engine(&app).track.lock().unwrap().thermal_events += 1;
                        let msg = format!("تحذير حرارة: كرت الشاشة وصل {gt}°C (الرجوع التلقائي عند 85°C)");
                        log(&app, "warn", &msg);
                        notify(&app, "تحذير حرارة كرت الشاشة", &msg);
                    }
                    hush::watchdog::ThermalAction::RevertGpuOverheat(gt) => {
                        let msg = format!("حماية حرارية: كرت الشاشة وصل {gt}°C، أُرجع كل شيء للوضع الأصلي");
                        emergency_revert(&app, &msg);
                        notify(&app, "حماية حرارية مفعّلة", &msg);
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                    hush::watchdog::ThermalAction::RevertCpuOverheat(ct) => {
                        let msg = format!("حماية حرارية: المعالج وصل {:.0}°C، أُرجع كل شيء للوضع الأصلي", ct);
                        emergency_revert(&app, &msg);
                        notify(&app, "حماية حرارية مفعّلة", &msg);
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                    hush::watchdog::ThermalAction::RevertSensorLost(which) => {
                        let msg = format!("توقفت قراءة حساس الحرارة ({which}): أُرجع كل شيء للوضع الأصلي احتياطاً");
                        emergency_revert(&app, &msg);
                        notify(&app, "فشل قراءة الحساس", &msg);
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                }
                // Closed-loop Adaptive Auto-Pilot tick: measures thermal stability & cooling capacity
                // and applies safe factory-bounded hardware adjustments (NEVER auto-overclocking!).
                {
                    let s = settings();
                    let e = engine(&app);
                    let elapsed_s = {
                        let mut mono = e.session_mono.lock().unwrap();
                        let start = mono.get_or_insert_with(Instant::now);
                        start.elapsed().as_secs()
                    };
                    let procs_now = procs::snapshot();
                    let anti_cheat = hush::hardware::anti_cheat_running(&procs_now)
                        || e.st
                            .lock()
                            .unwrap()
                            .games
                            .iter()
                            .any(|g| hush::hardware::has_anti_cheat(Path::new(&g.exe)));
                    let caps = e.gpu_caps.get_or_init(hush::gpu::capabilities);
                    let prev_tier = e.autopilot.lock().unwrap().tier();
                    let ap_action = e.autopilot.lock().unwrap().step(
                        elapsed_s,
                        s.smart_mode,
                        &t,
                        anti_cheat,
                        false,
                        caps.default_power_w.map(|w| w.round() as u32),
                        caps.max_power_w.map(|w| w.round() as u32),
                    );
                    let new_tier = e.autopilot.lock().unwrap().tier();
                    if new_tier != prev_tier {
                        let msg = match new_tier {
                            hush::autopilot::PerfTier::Tier3MaxHeadroom => "الوضع الذكي: أثبت جهازك تبريداً ممتازاً — فُعّل المستوى 3 (أقصى أداء آمن)",
                            hush::autopilot::PerfTier::Tier2Boosted => "الوضع الذكي: فُعّل المستوى 2 (أداء معزّز وتبريد استباقي)",
                            hush::autopilot::PerfTier::Tier1Clean => "الوضع الذكي: يعمل على المستوى 1 (تخفيف الخلفية واستقرار الحرارة)",
                            hush::autopilot::PerfTier::Tier0Base => "الوضع الذكي: رجوع للوضع الأساسي الآمن",
                        };
                        log(&app, "info", msg);
                    }
                    match ap_action {
                        hush::autopilot::AutoPilotAction::Hold => {}
                        hush::autopilot::AutoPilotAction::RevertToStock => {
                            let _ = hush::ipc::send_request(&hush::ipc::HelperRequest::RevertAll);
                            e.hw_helper_touched.store(false, std::sync::atomic::Ordering::SeqCst);
                        }
                        hush::autopilot::AutoPilotAction::ApplyHardware {
                            power_watts,
                            gpu_fan_pct,
                            ..
                        } => {
                            if let Some(w) = power_watts {
                                if hush::ipc::send_request(&hush::ipc::HelperRequest::SetGpuPower { watts: w }).is_ok() {
                                    e.hw_helper_touched.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                            }
                            if let Some(pct) = gpu_fan_pct {
                                if hush::ipc::send_request(&hush::ipc::HelperRequest::SetGpuFan { pct }).is_ok() {
                                    e.hw_helper_touched.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                            }
                        }
                    }
                }
                // Driver-crash detection: runs whenever GPU tuning is active (via journal OR via elevated Auto-Pilot helper).
                let gpu_tuned = engine(&app).st.lock().unwrap().j.gpu.is_some()
                    || engine(&app).hw_helper_touched.load(std::sync::atomic::Ordering::SeqCst);
                if gpu_tuned {
                    if let hush::gpu::GpuHealth::DriverCrash(why) = hush::gpu::health_check() {
                        let primary_exe = engine(&app).st.lock().unwrap().games.first().map(|g| g.exe.clone());
                        if let Some(exe) = primary_exe {
                            let mut p = hush::profiles::get(Path::new(&exe));
                            p.gpu_profile = None;
                            p.gpu_mode = hush::gpu::GpuMode::Stock;
                            let _ = hush::profiles::save(Path::new(&exe), p);
                        }
                        let msg = format!("انهيار تعريف كرت الشاشة ({why}): أُلغي بروفايل الكرت وأُرجع كل شيء للوضع الأصلي");
                        emergency_revert(&app, &msg);
                        notify(&app, "أُلغي بروفايل كرت الشاشة تلقائياً", &msg);
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                }
                // Keep PresentMon attached to the primary game PID if PresentMon is installed.
                if let Some(&pid) = pids.first() {
                    let e = engine(&app);
                    let mut b = e.bench.lock().unwrap();
                    let need_new = b.as_ref().is_none_or(|c| c.pid() != pid);
                    if need_new {
                        *b = hush::bench::PresentMonCollector::start(pid).ok();
                    }
                }
                if sampler.is_none() {
                    sampler = Sampler::new();
                }
                if let Some(s) = sampler.as_mut().and_then(|x| x.sample(&pids, &names)) {
                    let view = {
                        let e = engine(&app);
                        let mut p = e.perf.lock().unwrap();
                        p.window.push(s);
                        if p.window.len() > 5 {
                            p.window.remove(0);
                        }
                        let judged = perf::judge(&p.window);
                        if let Some((limit, a)) = &judged {
                            if *limit != Limit::Idle {
                                *p.counts.entry(*limit).or_default() += 1;
                                p.gpu += a.gpu_all;
                                p.core += a.core_max;
                                p.n += 1;
                            }
                        }
                        p.view = judged.map(|(limit, s)| PerfView { limit, s });
                        p.view.clone()
                    };
                    let _ = app.emit("perf", view);
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}
