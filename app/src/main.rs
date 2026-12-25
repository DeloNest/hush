#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod engine;
mod update;

use hush::{clean, diag, throttle, tweaks, util::*};
use std::path::PathBuf;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::Path,
    process::Command,
    sync::{atomic::{AtomicBool, Ordering}, Mutex},
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, RunEvent, Wry,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    pub auto: bool,
    pub power: bool,
    pub battery: bool,
    pub throttle: bool,
    pub cats: Vec<String>,
    pub suggest: bool,
    pub notify: bool,
    pub background: bool,
    pub theme: String,
    pub clean_auto: bool,
    pub auto_update: bool,
    pub extra: Vec<String>,
    pub smart_mode: hush::autopilot::SmartMode,
    pub auto_clock_boost: bool,
    /// "default" (throttle only), "max_close" (close unkept background apps), or "quiet".
    pub boost_mode: String,
    /// Lower-case exe names kept open alongside the game even in `max_close` mode.
    pub keep_running: Vec<String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            auto: true,
            power: true,
            battery: false,
            throttle: true,
            cats: vec!["browsers".into(), "sync".into(), "updaters".into()],
            suggest: true,
            notify: true,
            background: true,
            theme: "dark".into(),
            clean_auto: false,
            auto_update: true,
            extra: vec![],
            smart_mode: hush::autopilot::SmartMode::Auto,
            auto_clock_boost: false,
            boost_mode: "default".into(),
            keep_running: vec![],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Custom {
    pub path: String,
    pub name: String,
}
/// Changed only by Hush itself, never sent whole from the page.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct GameList {
    pub custom: Vec<Custom>,
    /// Lower-case exe paths, or game folders ending in a backslash.
    pub excluded: Vec<String>,
    pub suggested: Vec<Custom>,
    pub dismissed: Vec<String>,
}

/// %LOCALAPPDATA%\\Hush: Hush's own settings, games, journal, profiles, tweaks, clean log, and tools.
pub fn appdir() -> Res<PathBuf> {
    state()
}

/// On first run after splitting from HisnHush, COPY (never move or delete) game settings,
/// clean.json, and tools/ from %LOCALAPPDATA%\\HisnHush into %LOCALAPPDATA%\\Hush.
fn migrate_from_merged() {
    let Ok(dst) = appdir() else { return };
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else { return };
    let src = local.join("HisnHush");
    if !src.is_dir() {
        return;
    }
    let dst_settings = dst.join("settings.json");
    let src_settings = src.join("settings.json");
    if !dst_settings.exists() && src_settings.is_file() {
        if let Ok(s) = load_json::<Settings>(&src_settings) {
            let _ = save_json(&dst_settings, &s);
        }
    }
    let dst_clean = dst.join("clean.json");
    let src_clean = src.join("clean.json");
    if !dst_clean.exists() && src_clean.is_file() {
        let _ = fs::copy(&src_clean, &dst_clean);
    }
    let src_tools = src.join("tools");
    let dst_tools = dst.join("tools");
    if src_tools.is_dir() {
        let _ = fs::create_dir_all(&dst_tools);
        for e in fs::read_dir(&src_tools).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_file() {
                let target = dst_tools.join(e.file_name());
                if !target.exists() {
                    let _ = fs::copy(&p, &target);
                }
            }
        }
    }
}
pub fn settings() -> Settings {
    appdir().and_then(|d| load_json(&d.join("settings.json"))).unwrap_or_default()
}
pub fn list() -> GameList {
    state().and_then(|d| load_json(&d.join("games.json"))).unwrap_or_default()
}
pub fn edit_list(f: impl FnOnce(&mut GameList)) -> Res<()> {
    let _l = lock();
    let mut l = list();
    f(&mut l);
    save_json(&state()?.join("games.json"), &l)
}
/// Names come from files on disk: drop control and text-direction characters.
pub fn safe(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() && !matches!(*c as u32, 0x200E | 0x200F | 0x061C | 0x202A..=0x202E | 0x2066..=0x2069)).collect()
}
pub fn pretty_name(exe: &Path) -> String {
    let stem = exe.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let stem = stem.split("-Win64").next().unwrap_or(&stem).trim_end_matches("_x64").trim_end_matches("64").to_string();
    safe(if stem.is_empty() { "?" } else { &stem })
}

#[derive(Serialize, Deserialize, Clone)]
struct Event {
    time: u64,
    level: String,
    text: String,
    #[serde(default)]
    path: String,
}
pub fn log(app: &AppHandle, level: &str, text: &str) {
    log_at(app, level, text, Path::new(""));
}
/// Warnings and threats also raise a notification.
pub fn log_at(app: &AppHandle, level: &str, text: &str, path: &Path) {
    let e = Event { time: now(), level: level.into(), text: safe(text), path: safe(&path.to_string_lossy()) };
    if (level == "warn" || level == "bad") && settings().notify {
        let name = safe(&path.file_name().unwrap_or_default().to_string_lossy());
        let _ = app.notification().builder().title("Hush").body(if name.is_empty() { e.text.clone() } else { format!("{}
{name}", e.text) }).show();
    }
    if let (Ok(d), Ok(j)) = (appdir(), serde_json::to_string(&e)) {
        let _l = lock();
        let f = d.join("events.jsonl");
        if fs::metadata(&f).is_ok_and(|m| m.len() > 1 << 20) {
            let _ = fs::rename(&f, d.join("events.old.jsonl"));
        }
        if let Ok(mut f) = fs::OpenOptions::new().append(true).create(true).open(f) {
            let _ = writeln!(f, "{j}");
        }
    }
    let _ = app.emit("changed", ());
}
pub fn notify(app: &AppHandle, title: &str, body: &str) {
    if settings().notify {
        let _ = app.notification().builder().title(safe(title)).body(safe(body)).show();
    }
}

struct TrayItem(Mutex<Option<MenuItem<Wry>>>);
pub fn tray_state(app: &AppHandle, active: bool, label: &str) {
    if let Some(i) = app.state::<TrayItem>().0.lock().unwrap().as_ref() {
        let _ = i.set_text(if active { "إيقاف وضع اللعب" } else { "تفعيل وضع اللعب الآن" });
    }
    if let Some(t) = app.tray_by_id("hush") {
        let _ = t.set_tooltip(Some(if active { format!("Hush · وضع اللعب يعمل · {}", safe(label)) } else { "Hush".into() }));
    }
}

// ---------- views ----------
#[derive(Serialize)]
struct Eased {
    name: String,
    count: usize,
}
#[derive(Serialize)]
struct Snapshot {
    active: bool,
    manual: bool,
    since: u64,
    games: Vec<engine::Running>,
    power: bool,
    eased: Vec<Eased>,
    closed: Vec<String>,
    settings: Settings,
    autostart: bool,
    version: String,
    library: usize,
    suggested: Vec<Custom>,
    perf: Option<engine::PerfView>,
    update: Option<update::View>,
}

#[tauri::command(async)]
fn snapshot(app: AppHandle) -> Res<Snapshot> {
    let e = engine::engine(&app);
    let st = e.st.lock().unwrap();
    let mut by: BTreeMap<String, usize> = BTreeMap::new();
    for t in &st.j.throttled {
        *by.entry(t.name.clone()).or_default() += 1;
    }
    let mut eased: Vec<Eased> = by.into_iter().map(|(name, count)| Eased { name: safe(&name), count }).collect();
    eased.sort_by_key(|a| std::cmp::Reverse(a.count));
    let mut games = st.games.clone();
    games.dedup_by(|a, b| a.name == b.name);
    for g in &mut games {
        g.name = safe(&g.name);
    }
    let snap = Snapshot {
        active: st.j.active,
        manual: st.manual,
        since: st.j.started,
        games,
        power: st.j.power.is_some(),
        eased,
        closed: st.closed.clone(),
        settings: settings(),
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        version: app.package_info().version.to_string(),
        library: e.lib.lock().unwrap().games.len(),
        suggested: list().suggested,
        perf: if st.j.active { e.perf.lock().unwrap().view.clone() } else { None },
        update: update::view(&app),
    };
    Ok(snap)
}

#[tauri::command(async)]
fn boost(app: AppHandle, on: bool) {
    engine::set_manual(&app, on);
}

#[derive(Serialize)]
struct GameRow {
    /// Game folder for library games, exe path for games the user added.
    id: String,
    name: String,
    source: String,
    hidden: bool,
    running: bool,
    starting: bool,
    custom: bool,
    playable: bool,
    /// Shown in the options menu: the main executable, or the folder.
    path: String,
}
#[derive(Serialize)]
struct GamesView {
    games: Vec<GameRow>,
    scanning: bool,
}
#[tauri::command(async)]
fn games(app: AppHandle, rescan: bool) -> Res<GamesView> {
    engine::library(&app, rescan);
    let gl = list();
    let e = engine::engine(&app);
    let (running, starting): (Vec<String>, Option<String>) = {
        let st = e.st.lock().unwrap();
        (st.games.iter().map(|g| path_key(Path::new(&g.exe))).collect(), st.launched.as_ref().filter(|l| !l.seen).map(|l| l.key.clone()))
    };
    let lib = e.lib.lock().unwrap();
    let mut out: Vec<GameRow> = lib
        .games
        .iter()
        .map(|g| GameRow {
            id: g.dir.clone(),
            name: safe(&g.name),
            source: g.source.into(),
            hidden: gl.excluded.contains(&g.dir),
            running: running.iter().any(|r| r.starts_with(&g.dir)),
            starting: starting.as_deref() == Some(g.dir.as_str()),
            custom: false,
            playable: g.launch.is_some(),
            path: safe(g.exe.as_deref().unwrap_or(&g.dir)),
        })
        .collect();
    for c in &gl.custom {
        let k = path_key(Path::new(&c.path));
        out.push(GameRow { id: c.path.clone(), name: safe(&c.name), source: "custom".into(), hidden: gl.excluded.contains(&k), running: running.contains(&k), starting: starting.as_deref() == Some(k.as_str()), custom: true, playable: true, path: safe(&c.path) });
    }
    out.sort_by_key(|g| g.name.to_lowercase());
    Ok(GamesView { games: out, scanning: e.scanning.load(Ordering::SeqCst) })
}

#[derive(Serialize)]
struct AppGroup {
    /// Unique group key (for apps: exe name; for grouped services: vendor/source key).
    id: String,
    /// Human-readable real name (e.g. "Helium", "Spotify", "Apple", "VMware").
    name: String,
    /// Optional source/vendor label or member service list summary.
    source: String,
    /// All lower-case `.exe` names covered by this group (toggling keeps/releases all of them).
    exes: Vec<String>,
    /// Representative `.exe` path for extracting the real app icon.
    path: String,
    /// Total running process count in this group.
    instances: usize,
    /// True if all `exes` in this group are currently in `settings.keep_running`.
    kept: bool,
    /// True if this is a background service group rather than a desktop app.
    is_service: bool,
}

#[derive(Serialize)]
struct RunningAppsView {
    apps: Vec<AppGroup>,
    services: Vec<AppGroup>,
    /// Saved `keep_running` exe names that are NOT currently running (only if the user saved them).
    saved_inactive: Vec<String>,
}

/// Known tray/utility desktop apps that may sit in the system tray without an open window.
const KNOWN_TRAY_APPS: &[&str] = &[
    "eartrumpet.exe", "twinkle tray.exe", "fxsound.exe", "spotify.exe", "discord.exe",
    "voicemeeter.exe", "voicemeeterpro.exe", "voicemeeter8.exe", "obs64.exe", "obs32.exe",
    "telegram.exe", "whatsapp.exe", "whatsapp.root.exe", "slack.exe", "notion.exe",
    "snippingtool.exe", "sharex.exe", "greenshot.exe", "powertoys.exe", "everything.exe",
    "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe", "zen.exe",
];

fn clean_vendor(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for suffix in [
        ", Inc.", " Inc.", ", Inc", " Inc", ", LLC", " LLC", " Corporation", " Corp.", " Corp",
        " Co., Ltd.", " Co.,Ltd.", " Ltd.", " Ltd", " Limited", " Software", " GmbH", " B.V.",
        " Electronics", " Technologies", " Technology",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
    }
    if s.eq_ignore_ascii_case("apple computer") {
        return "Apple".into();
    }
    if s.to_lowercase().contains("vmware") {
        return "VMware".into();
    }
    if s.to_lowercase().contains("samsung") {
        return "Samsung".into();
    }
    if s.to_lowercase().contains("cloudflare") {
        return "Cloudflare".into();
    }
    if s.to_lowercase().contains("zerotier") {
        return "ZeroTier".into();
    }
    safe(&s)
}

/// Extracts a clean display name for a desktop app using PE Version Info (fixing forks like Helium -> chrome.exe).
fn real_app_name(path: &Path, meta: &hush::procs::ExeMeta) -> String {
    let exe_l = path.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    // For Chromium forks (e.g. Helium running as chrome.exe), prefer ProductName or parent folder over "chrome".
    if exe_l == "chrome.exe" {
        if let Some(p) = meta.product.as_deref().filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("chromium")) {
            return safe(p);
        }
        if let Some(d) = meta.description.as_deref().filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("chromium")) {
            return safe(d);
        }
        // Check ancestor folder name (e.g. ...\Helium\Application\chrome.exe -> "Helium").
        for anc in path.ancestors().skip(1).take(3) {
            if let Some(f) = anc.file_name().map(|s| s.to_string_lossy().to_string()) {
                if !matches!(f.to_lowercase().as_str(), "application" | "bin" | "program files" | "program files (x86)" | "local" | "programs") {
                    return safe(&f);
                }
            }
        }
    }
    // Prefer short, clean ProductName or FileDescription if not generic.
    for cand in [meta.product.as_deref(), meta.description.as_deref()].into_iter().flatten() {
        let c = cand.trim();
        if !c.is_empty() && c.len() <= 36 && !c.to_lowercase().contains("electron") && !c.to_lowercase().contains("host process") {
            return safe(c);
        }
    }
    pretty_name(path)
}

/// Determines the logical source/vendor name for grouping background services.
fn service_source_name(path: &Path, exe_l: &str, meta: &hush::procs::ExeMeta) -> String {
    if exe_l.starts_with("apple") || exe_l.starts_with("ipod") || exe_l.starts_with("itunes") || exe_l == "mdnsresponder.exe" {
        return "Apple".into();
    }
    if exe_l.starts_with("vmware") {
        return "VMware".into();
    }
    if exe_l.starts_with("ss_conn_") {
        return "Samsung".into();
    }
    if exe_l.contains("antigravity") || path.to_string_lossy().to_lowercase().contains("antigravity") {
        return "Antigravity".into();
    }
    if exe_l.contains("codex") || exe_l.contains("cowork") {
        return "AI / Dev Services".into();
    }
    if let Some(comp) = meta.company.as_deref().filter(|x| !x.trim().is_empty()) {
        let c = clean_vendor(comp);
        if !c.is_empty() && !c.eq_ignore_ascii_case("unknown") {
            return c;
        }
    }
    if let Some(prod) = meta.product.as_deref().filter(|x| !x.trim().is_empty() && x.len() <= 32) {
        return safe(prod);
    }
    // Fallback to top-level install folder under Program Files / AppData\Local.
    let s = path.to_string_lossy();
    let lower = s.to_lowercase();
    for root in ["\\program files\\", "\\program files (x86)\\", "\\appdata\\local\\", "\\appdata\\roaming\\"] {
        if let Some(pos) = lower.find(root) {
            let rest = &s[pos + root.len()..];
            if let Some(folder) = rest.split('\\').next().filter(|f| !f.is_empty() && !f.eq_ignore_ascii_case("programs")) {
                return safe(folder);
            }
        }
    }
    pretty_name(path)
}

#[tauri::command(async)]
fn running_apps(app: AppHandle) -> RunningAppsView {
    let s = settings();
    let gl = list();
    let procs = hush::procs::snapshot();
    let win_pids = hush::window::visible_window_pids();
    let e = engine::engine(&app);
    let (dirs, active_pids) = {
        let lib = e.lib.lock().unwrap();
        let st = e.st.lock().unwrap();
        (engine::game_dirs(&lib, &gl), st.games.iter().map(|g| g.pid).collect::<Vec<_>>())
    };

    // First pass: find which exe names have at least one visible window (multi-process apps like Helium/Spotify/Antigravity).
    let mut app_exes: std::collections::HashSet<String> = std::collections::HashSet::new();
    for p in &procs {
        let exe = p.lname();
        if win_pids.contains(&p.pid) || KNOWN_TRAY_APPS.contains(&exe.as_str()) {
            app_exes.insert(exe);
        }
    }

    struct SvcAccum {
        src: String,
        path: String,
        exes: Vec<String>,
        names: Vec<String>,
        instances: usize,
    }
    let mut apps_map: BTreeMap<String, AppGroup> = BTreeMap::new();
    let mut svc_map: BTreeMap<String, SvcAccum> = BTreeMap::new();
    let mut active_exe_set: std::collections::HashSet<String> = std::collections::HashSet::new();

    for p in &procs {
        if !hush::guard::is_closable_user_app(p, &dirs, &active_pids) {
            continue;
        }
        let Some(path) = p.path.as_deref() else { continue };
        let exe = p.lname();
        active_exe_set.insert(exe.clone());
        let path_str = path.to_string_lossy().to_string();
        let meta = hush::procs::exe_meta(path);

        if app_exes.contains(&exe) {
            let name = real_app_name(path, &meta);
            let vendor = meta.company.as_deref().map(clean_vendor).unwrap_or_default();
            let kept = s.keep_running.iter().any(|k| k.eq_ignore_ascii_case(&exe));
            apps_map
                .entry(exe.clone())
                .and_modify(|g| g.instances += 1)
                .or_insert(AppGroup {
                    id: format!("app:{exe}"),
                    name,
                    source: vendor,
                    exes: vec![exe],
                    path: path_str,
                    instances: 1,
                    kept,
                    is_service: false,
                });
        } else {
            let src = service_source_name(path, &exe, &meta);
            let key = src.to_lowercase();
            let pretty = pretty_name(path);
            let entry = svc_map.entry(key).or_insert_with(|| SvcAccum {
                src,
                path: path_str.clone(),
                exes: vec![],
                names: vec![],
                instances: 0,
            });
            if !entry.exes.contains(&exe) {
                entry.exes.push(exe);
            }
            if !entry.names.iter().any(|n| n.eq_ignore_ascii_case(&pretty)) {
                entry.names.push(pretty);
            }
            entry.instances += 1;
        }
    }

    let mut apps: Vec<AppGroup> = apps_map.into_values().collect();
    apps.sort_by(|a, b| b.kept.cmp(&a.kept).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));

    let mut services: Vec<AppGroup> = svc_map
        .into_iter()
        .map(|(k, acc)| {
            let kept = !acc.exes.is_empty() && acc.exes.iter().all(|x| s.keep_running.iter().any(|k| k.eq_ignore_ascii_case(x)));
            let source = if acc.names.len() <= 3 {
                acc.names.join("، ")
            } else {
                format!("{}، {} (+{} خدمات)", acc.names[0], acc.names[1], acc.names.len() - 2)
            };
            AppGroup {
                id: format!("svc:{k}"),
                name: acc.src,
                source,
                exes: acc.exes,
                path: acc.path,
                instances: acc.instances,
                kept,
                is_service: true,
            }
        })
        .collect();
    services.sort_by(|a, b| b.kept.cmp(&a.kept).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));

    let saved_inactive: Vec<String> = s
        .keep_running
        .iter()
        .filter(|k| !active_exe_set.contains(&k.to_lowercase()))
        .cloned()
        .collect();

    RunningAppsView { apps, services, saved_inactive }
}

#[tauri::command(async)]
fn set_boost_mode(app: AppHandle, mode: String) -> Res<()> {
    let smart = match mode.as_str() {
        "default" => hush::autopilot::SmartMode::Auto,
        "max_close" => hush::autopilot::SmartMode::MaxSafe,
        "quiet" => hush::autopilot::SmartMode::Quiet,
        _ => return Err("وضع غير معروف".into()),
    };
    let mut s = settings();
    s.boost_mode = mode;
    s.smart_mode = smart;
    {
        let _l = lock();
        save_json(&appdir()?.join("settings.json"), &s)?;
    }
    engine::apply_live_mode(&app);
    let _ = app.emit("changed", ());
    Ok(())
}

#[tauri::command(async)]
fn game_play(app: AppHandle, id: String, mode: Option<String>) -> Res<()> {
    if let Some(m) = mode {
        let _ = set_boost_mode(app.clone(), m);
    }
    let e = engine::engine(&app);
    let found = e.lib.lock().unwrap().get(&id).cloned();
    let (name, key, launch) = match found {
        Some(g) => {
            let l = g.launch.clone().ok_or("لا نعرف كيف نشغّل هذه اللعبة. شغّلها من مشغّلها.")?;
            (g.name, g.dir, l)
        }
        None => {
            let c = list().custom.into_iter().find(|c| c.path == id).ok_or("اللعبة غير موجودة.")?;
            let k = path_key(Path::new(&c.path));
            (c.name, k, hush::games::Launch { file: c.path, args: String::new() })
        }
    };
    engine::play(&app, &name, &key, &launch).map_err(|e| format!("تعذّر تشغيل {}: {}", safe(&name), safe(&e)))?;
    log(&app, "info", &format!("شغّلت {} من التطبيق", safe(&name)));
    Ok(())
}

/// Opens the game folder in Explorer with the main executable selected.
#[tauri::command(async)]
fn game_reveal(app: AppHandle, id: String) -> Res<()> {
    let g = engine::engine(&app).lib.lock().unwrap().get(&id).cloned();
    let target = match g {
        Some(g) => g.exe.unwrap_or(g.dir),
        None => list().custom.into_iter().find(|c| c.path == id).ok_or("اللعبة غير موجودة.")?.path,
    };
    let p = Path::new(&target);
    let mut c = Command::new("explorer.exe");
    if p.is_file() {
        use std::os::windows::process::CommandExt;
        c.raw_arg(format!("/select,\"{}\"", p.display()));
    } else if p.is_dir() {
        c.arg(p);
    } else {
        return Err("مجلد اللعبة غير موجود.".into());
    }
    c.spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Serialize, Clone)]
struct GameArt {
    url: String,
    is_cover: bool,
}

/// Cover picture or icon as a data URL, cached for the session.
/// Priority: custom cover -> local launcher cover -> auto-fetched HD Steam CDN cover (cached on disk) -> .exe icon.
#[tauri::command(async)]
fn game_art(app: AppHandle, id: String) -> Option<GameArt> {
    let cache = app.state::<ArtCache>();
    if let Some(v) = cache.0.lock().unwrap().get(&id) {
        return v.clone();
    }
    let g = engine::engine(&app).lib.lock().unwrap().get(&id).cloned();
    let custom_game = if g.is_none() {
        list().custom.into_iter().find(|c| c.path == id)
    } else {
        None
    };
    let name = g
        .as_ref()
        .map(|x| x.name.clone())
        .or_else(|| custom_game.as_ref().map(|c| c.name.clone()))
        .unwrap_or_default();

    let v = (|| {
        // 1. User-selected custom cover
        if let Some((b, mime)) = hush::art::load_custom_cover(&id) {
            return Some(GameArt {
                url: format!("data:{mime};base64,{}", base64(&b)),
                is_cover: true,
            });
        }
        // 2. Launcher's local cover image on disk
        if let Some(a) = g.as_ref().and_then(|g| g.art.clone()) {
            if let Ok(b) = fs::read(&a) {
                if let Some(mime) = hush::art::detect_mime(&b) {
                    return Some(GameArt {
                        url: format!("data:{mime};base64,{}", base64(&b)),
                        is_cover: true,
                    });
                }
            }
        }
        // 3. Auto-fetched HD cover from Steam Store CDN (cached locally in %LOCALAPPDATA%\Hush\art_cache)
        if !name.is_empty() {
            if let Some((b, mime)) = hush::art::fetch_or_cached_cover(&name) {
                return Some(GameArt {
                    url: format!("data:{mime};base64,{}", base64(&b)),
                    is_cover: true,
                });
            }
        }
        // 4. Fallback: crisp .exe icon
        let exe = match &g {
            Some(g) => g.exe.clone()?,
            None => custom_game.map(|c| c.path)?,
        };
        hush::icon::png(Path::new(&exe), 256).map(|b| GameArt {
            url: format!("data:image/png;base64,{}", base64(&b)),
            is_cover: false,
        })
    })();
    cache.0.lock().unwrap().insert(id, v.clone());
    v
}

#[tauri::command(async)]
fn game_set_art(app: AppHandle, id: String) -> Res<bool> {
    let Some(p) = app
        .dialog()
        .file()
        .set_title("اختر صورة غلاف اللعبة")
        .add_filter("صور", &["jpg", "jpeg", "png", "webp"])
        .blocking_pick_file()
    else {
        return Ok(false);
    };
    let p = p.into_path().map_err(|e| e.to_string())?;
    hush::art::save_custom_cover(&id, &p)?;
    app.state::<ArtCache>().0.lock().unwrap().remove(&id);
    let _ = app.emit("changed", ());
    Ok(true)
}

/// A program's own icon for its card; read from the file, never by running it.
#[tauri::command(async)]
fn prog_icon(app: AppHandle, path: String) -> Option<String> {
    let k = format!("p:{}", path.to_lowercase());
    let cache = app.state::<IconCache>();
    if let Some(v) = cache.0.lock().unwrap().get(&k) {
        return v.clone();
    }
    let v = hush::icon::png(Path::new(&path), 64).map(|b| format!("data:image/png;base64,{}", base64(&b)));
    cache.0.lock().unwrap().insert(k, v.clone());
    v
}
struct ArtCache(Mutex<std::collections::HashMap<String, Option<GameArt>>>);
struct IconCache(Mutex<std::collections::HashMap<String, Option<String>>>);
pub struct SensorsState(pub Mutex<hush::sensors::SensorHub>);

#[derive(Serialize)]
struct FpsCompare {
    game_name: String,
    before_fps: Option<f64>,
    before_low1: Option<f64>,
    after_fps: f64,
    after_low1: Option<f64>,
    delta_pct: Option<f64>,
    mode: String,
}

#[derive(Serialize)]
struct LiveTelemetry {
    hardware: hush::hardware::HardwareInfo,
    sensors: hush::sensors::Telemetry,
    bench: hush::bench::BenchStatus,
    conflicts: Vec<hush::hardware::ConflictTool>,
    anti_cheat_games: Vec<String>,
    autopilot: hush::autopilot::AutoPilotView,
    helper_connected: bool,
    fps_compare: Option<FpsCompare>,
}

#[tauri::command(async)]
fn live_telemetry(app: AppHandle, hub: tauri::State<'_, SensorsState>) -> LiveTelemetry {
    let (hardware, sensors) = {
        let h = hub.0.lock().unwrap();
        (h.hardware().clone(), h.sample())
    };
    let procs = hush::procs::snapshot();
    let conflicts = hush::hardware::conflicting_tools(&procs);
    let e = engine::engine(&app);
    let bench = match e.bench.lock().unwrap().as_ref() {
        Some(c) => c.snapshot(),
        None => hush::bench::BenchStatus {
            state: "idle".into(),
            pid: None,
            presentmon_found: true,
            stats: None,
        },
    };
    let (gaming, anti_cheat_games): (bool, Vec<String>) = {
        let st = e.st.lock().unwrap();
        let ac = st
            .games
            .iter()
            .filter(|g| hush::hardware::has_anti_cheat(Path::new(&g.exe)))
            .map(|g| g.name.clone())
            .collect();
        (st.j.active, ac)
    };
    let helper_connected = matches!(
        hush::ipc::send_request(&hush::ipc::HelperRequest::Ping),
        Ok(hush::ipc::HelperResponse::Pong { .. })
    );
    let autopilot = e.autopilot.lock().unwrap().view(
        settings().smart_mode,
        &hardware,
        &sensors,
        gaming,
        !anti_cheat_games.is_empty(),
        helper_connected,
    );
    // Find the most recent game session with recorded FPS to display Before/After comparison.
    let fps_compare = hush::profiles::load_all()
        .into_iter()
        .filter_map(|(k, p)| {
            let last = p.last_report?;
            let after_fps = last.avg_fps?;
            let before_fps = p.prev_report.as_ref().and_then(|r| r.avg_fps);
            let before_low1 = p.prev_report.as_ref().and_then(|r| r.low_1_pct_fps);
            let delta_pct = before_fps.filter(|&b| b > 1.0).map(|b| ((after_fps - b) / b) * 100.0);
            Some((
                last.timestamp,
                FpsCompare {
                    game_name: pretty_name(Path::new(&k)),
                    before_fps,
                    before_low1,
                    after_fps,
                    after_low1: last.low_1_pct_fps,
                    delta_pct,
                    mode: last.mode,
                },
            ))
        })
        .max_by_key(|(ts, _)| *ts)
        .map(|(_, c)| c);

    LiveTelemetry {
        hardware,
        sensors,
        bench,
        conflicts,
        anti_cheat_games,
        autopilot,
        helper_connected,
        fps_compare,
    }
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

#[tauri::command(async)]
fn game_add(app: AppHandle) -> Res<bool> {
    let Some(p) = app.dialog().file().set_title("اختر ملف تشغيل اللعبة").add_filter("برامج", &["exe"]).blocking_pick_file() else { return Ok(false) };
    let p = p.into_path().map_err(|e| e.to_string())?;
    add_custom(&app, &p.to_string_lossy())?;
    Ok(true)
}
fn add_custom(app: &AppHandle, path: &str) -> Res<()> {
    let p = Path::new(path);
    if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) || !p.is_file() {
        return Err("اختر ملف .exe موجوداً.".into());
    }
    let windir = dir_key(Path::new(&std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())));
    let k = path_key(p);
    if k.starts_with(&windir) {
        return Err("هذا ملف من Windows وليس لعبة.".into());
    }
    let name = pretty_name(p);
    edit_list(|l| {
        l.suggested.retain(|c| path_key(Path::new(&c.path)) != k);
        l.excluded.retain(|x| *x != k);
        if !l.custom.iter().any(|c| path_key(Path::new(&c.path)) == k) {
            l.custom.push(Custom { path: path.into(), name: name.clone() });
        }
    })?;
    log(app, "info", &format!("أُضيفت لعبة: {name}"));
    Ok(())
}
#[tauri::command(async)]
fn game_hide(app: AppHandle, id: String, hidden: bool) -> Res<()> {
    let k = if id.ends_with('\\') { id.to_lowercase() } else { path_key(Path::new(&id)) };
    edit_list(|l| {
        l.excluded.retain(|x| *x != k);
        if hidden {
            l.excluded.push(k.clone());
        }
    })?;
    let _ = app.emit("changed", ());
    Ok(())
}
#[tauri::command(async)]
fn game_remove(app: AppHandle, path: String) -> Res<()> {
    let k = path_key(Path::new(&path));
    edit_list(|l| {
        l.custom.retain(|c| path_key(Path::new(&c.path)) != k);
        l.excluded.retain(|x| *x != k);
        l.dismissed.push(k.clone());
    })?;
    let _ = app.emit("changed", ());
    Ok(())
}
#[tauri::command(async)]
fn suggestion(app: AppHandle, path: String, accept: bool) -> Res<()> {
    if accept {
        return add_custom(&app, &path);
    }
    let k = path_key(Path::new(&path));
    edit_list(|l| {
        l.suggested.retain(|c| path_key(Path::new(&c.path)) != k);
        l.dismissed.push(k.clone());
    })?;
    let _ = app.emit("changed", ());
    Ok(())
}

#[derive(Serialize)]
struct Tweak {
    id: &'static str,
    on: bool,
}
#[tauri::command(async)]
fn tweaks_list() -> (Vec<Tweak>, bool) {
    (tweaks::IDS.iter().map(|id| Tweak { id, on: tweaks::current(id).unwrap_or(false) }).collect(), tweaks::changed_any())
}
#[tauri::command(async)]
fn tweak_set(app: AppHandle, id: String, on: bool) -> Res<()> {
    tweaks::set(&id, on).map_err(|e| format!("لم يُطبّق التغيير: {}", safe(&e)))?;
    log(&app, "info", &format!("تغيّر إعداد دائم: {id} ← {}", if on { "مفعّل" } else { "مطفأ" }));
    Ok(())
}
#[tauri::command(async)]
fn settings_advice(app: AppHandle, hub: tauri::State<'_, SensorsState>) -> Vec<hush::advisor::AdviceItem> {
    let (hw, sensors) = {
        let h = hub.0.lock().unwrap();
        (h.hardware().clone(), h.sample())
    };
    let stats = engine::engine(&app).bench.lock().unwrap().as_ref().and_then(|c| c.snapshot().stats);
    hush::advisor::advise_settings(&hw, &sensors, stats.as_ref())
}

#[tauri::command(async)]
fn ab_evaluate(input: hush::advisor::AbInput) -> Res<hush::advisor::AbVerdict> {
    hush::advisor::evaluate_ab(&input)
}

#[derive(Serialize)]
struct BoostToolsStatus {
    gpu: hush::gpu::GpuCapabilities,
    fancontrol_found: bool,
    presentmon_found: bool,
    tools_dir: String,
}

#[tauri::command(async)]
fn fan_headers_get() -> Vec<hush::fans::HeaderConfig> {
    hush::fans::load_headers()
}

#[tauri::command(async)]
fn fan_headers_save(app: AppHandle, headers: Vec<hush::fans::HeaderConfig>) -> Res<()> {
    hush::fans::save_headers(headers)?;
    log(&app, "info", "حُفظت إعدادات منافذ المراوح والمضخة");
    let _ = app.emit("changed", ());
    Ok(())
}

#[tauri::command(async)]
fn hw_restore_board_fans(app: AppHandle) -> Res<()> {
    let _ = hush::ipc::send_request(&hush::ipc::HelperRequest::RestoreBoardFansAuto);
    log(&app, "info", "أُرجعت جميع منافذ مراوح اللوحة الأم إلى BIOS Auto");
    Ok(())
}

#[tauri::command(async)]
fn hw_helper_start() -> Res<()> {
    hush::ipc::launch_elevated_helper()
}

#[tauri::command(async)]
fn hw_helper_status() -> hush::ipc::HelperResponse {
    match hush::ipc::send_request(&hush::ipc::HelperRequest::Ping) {
        Ok(r) => r,
        Err(message) => hush::ipc::HelperResponse::Error { message },
    }
}

#[tauri::command(async)]
fn hw_set_gpu_power(app: AppHandle, watts: u32) -> Res<()> {
    match hush::ipc::send_request(&hush::ipc::HelperRequest::SetGpuPower { watts })? {
        hush::ipc::HelperResponse::Ok => {
            log(&app, "info", &format!("تم ضبط حد طاقة كرت الشاشة إلى {watts}W"));
            Ok(())
        }
        hush::ipc::HelperResponse::Error { message } => Err(message),
        _ => Ok(()),
    }
}

#[tauri::command(async)]
fn hw_set_gpu_fan(app: AppHandle, pct: u32) -> Res<()> {
    match hush::ipc::send_request(&hush::ipc::HelperRequest::SetGpuFan { pct })? {
        hush::ipc::HelperResponse::Ok => {
            log(&app, "info", &format!("تم ضبط مروحة كرت الشاشة إلى {pct}%"));
            Ok(())
        }
        hush::ipc::HelperResponse::Error { message } => Err(message),
        _ => Ok(()),
    }
}

#[tauri::command(async)]
fn hw_restore_gpu_fan(app: AppHandle) -> Res<()> {
    match hush::ipc::send_request(&hush::ipc::HelperRequest::RestoreGpuFan)? {
        hush::ipc::HelperResponse::Ok => {
            log(&app, "info", "تم إرجاع مروحة كرت الشاشة للوضع التلقائي (Auto)");
            Ok(())
        }
        hush::ipc::HelperResponse::Error { message } => Err(message),
        _ => Ok(()),
    }
}

#[tauri::command(async)]
fn hw_set_gpu_clocks(app: AppHandle, core_mhz: i32, mem_mhz: i32) -> Res<Option<u64>> {
    match hush::ipc::send_request(&hush::ipc::HelperRequest::SetGpuClocks { core_mhz, mem_mhz })? {
        hush::ipc::HelperResponse::PendingConfirm { seconds } => {
            log(&app, "info", &format!("طُبّقت إزاحة التردد (نواة {core_mhz:+} MHz / ذاكرة {mem_mhz:+} MHz) — بانتظار التأكيد خلال {seconds} ثانية"));
            Ok(Some(seconds))
        }
        hush::ipc::HelperResponse::Ok => {
            log(&app, "info", "تمت إعادة إزاحة الترددات إلى 0 MHz");
            Ok(None)
        }
        hush::ipc::HelperResponse::Error { message } => Err(message),
        _ => Ok(None),
    }
}

#[tauri::command(async)]
fn hw_confirm_gpu_clocks(app: AppHandle) -> Res<()> {
    match hush::ipc::send_request(&hush::ipc::HelperRequest::ConfirmGpuClocks)? {
        hush::ipc::HelperResponse::Ok => {
            log(&app, "ok", "تم تأكيد استقرار إزاحة الترددات");
            Ok(())
        }
        hush::ipc::HelperResponse::Error { message } => Err(message),
        _ => Ok(()),
    }
}

#[tauri::command(async)]
fn hw_probe() -> hush::ipc::HardwareProbeReport {
    hush::ipc::HardwareProbeReport {
        nvapi: hush::nvapi::probe(),
        pawnio: hush::pawnio::probe(),
        helper_elevated: false,
    }
}

#[tauri::command(async)]
fn reveal(path: String) -> Res<()> {
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Err("المسار غير موجود.".into());
    }
    let explorer = PathBuf::from(std::env::var_os("SystemRoot").ok_or("SystemRoot")?).join("explorer.exe");
    Command::new(explorer).arg(&p).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command(async)]
fn boost_tools_status() -> BoostToolsStatus {
    let tools_dir = appdir()
        .map(|d| {
            let t = d.join("tools");
            let _ = fs::create_dir_all(&t);
            t.to_string_lossy().to_string()
        })
        .unwrap_or_default();
    BoostToolsStatus {
        gpu: hush::gpu::capabilities(),
        fancontrol_found: hush::fans::find_fancontrol().is_some(),
        presentmon_found: hush::bench::find_presentmon().is_some(),
        tools_dir,
    }
}

#[tauri::command(async)]
fn gpu_capabilities() -> hush::gpu::GpuCapabilities {
    hush::gpu::capabilities()
}

#[tauri::command(async)]
fn game_profile_get(exe: String) -> hush::profiles::GameProfile {
    hush::profiles::get(Path::new(&exe))
}

#[tauri::command(async)]
fn game_profile_set(app: AppHandle, exe: String, profile: hush::profiles::GameProfile) -> Res<()> {
    hush::profiles::save(Path::new(&exe), profile)?;
    let _ = app.emit("changed", ());
    Ok(())
}

#[tauri::command(async)]
fn revert_all(app: AppHandle) -> Res<()> {
    engine::emergency_revert(&app, "أُرجع كل شيء بطلبك");
    let _ = hush::ipc::send_request(&hush::ipc::HelperRequest::RevertAll);
    let _ = tweaks::restore_all();
    log(&app, "info", "تم إرجاع كل إعدادات وضع اللعب والكرت والمراوح والتحسينات إلى حالتها الأصلية");
    let _ = app.emit("changed", ());
    Ok(())
}

#[tauri::command(async)]
fn tweaks_restore(app: AppHandle) -> Res<()> {
    tweaks::restore_all().map_err(|e| format!("لم تُسترجع كل القيم: {}", safe(&e)))?;
    log(&app, "info", "أعدنا الإعدادات الدائمة إلى ما كانت عليه");
    Ok(())
}

// ---------- cleanup ----------
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct CleanLog {
    last: u64,
    freed: u64,
}
fn clean_log() -> CleanLog {
    appdir().and_then(|d| load_json(&d.join("clean.json"))).unwrap_or_default()
}
fn record_clean(freed: u64) {
    let _l = lock();
    let mut c = clean_log();
    c.last = now();
    c.freed += freed;
    if let Ok(d) = appdir() {
        let _ = save_json(&d.join("clean.json"), &c);
    }
}
fn mb(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} GB", b as f64 / 1073741824.0) } else { format!("{:.0} MB", b as f64 / 1048576.0) }
}

#[derive(Serialize)]
struct CleanView {
    temp: clean::Size,
    crash: clean::Size,
    bin: clean::Size,
    last: u64,
    freed: u64,
}
#[tauri::command(async)]
fn clean_status() -> CleanView {
    let c = clean_log();
    CleanView { temp: clean::temp_size(), crash: clean::crash_size(), bin: clean::bin_size(), last: c.last, freed: c.freed }
}
#[tauri::command(async)]
fn clean_run(app: AppHandle, kind: String) -> Res<clean::Size> {
    let s = match kind.as_str() {
        "temp" => clean::clean_temp(),
        "crash" => clean::clean_crash(),
        "bin" => clean::empty_bin().map_err(|e| format!("لم تُفرَّغ سلة المهملات: {}", safe(&e)))?,
        _ => return Err("unknown".into()),
    };
    record_clean(s.bytes);
    let what = match kind.as_str() { "temp" => "الملفات المؤقتة", "crash" => "تقارير الأعطال", _ => "سلة المهملات" };
    log(&app, "info", &format!("نظّفنا {what}: {} ملف، {}", s.files, mb(s.bytes)));
    Ok(s)
}
static CLEANING: AtomicBool = AtomicBool::new(false);
/// Once a day, never while playing.
pub fn auto_clean(app: &AppHandle) {
    if !settings().clean_auto || now().saturating_sub(clean_log().last) < 86400 || engine::engine(app).st.lock().unwrap().j.active || CLEANING.swap(true, Ordering::SeqCst) {
        return;
    }
    let a = app.clone();
    std::thread::spawn(move || {
        let t = clean::clean_temp();
        let c = clean::clean_crash();
        let b = clean::clean_bin_older(30);
        let total = t.bytes + c.bytes + b.bytes;
        record_clean(total);
        if t.files + c.files + b.files > 0 {
            log(&a, "info", &format!("التنظيف اليومي: {} من المؤقتات وتقارير الأعطال وسلة المهملات الأقدم من 30 يوماً", mb(total)));
        }
        CLEANING.store(false, Ordering::SeqCst);
    });
}

#[tauri::command(async)]
fn diagnose() -> diag::Facts {
    diag::facts()
}

#[derive(Serialize)]
struct Category {
    id: &'static str,
    names: Vec<&'static str>,
}
#[tauri::command]
fn categories() -> Vec<Category> {
    throttle::CATEGORIES.iter().map(|(id, n)| Category { id, names: n.to_vec() }).collect()
}

/// Opens a page of Windows Settings. Only pages on this list.
#[tauri::command(async)]
fn open_page(id: String) -> Res<()> {
    let uri = match id.as_str() {
        "display" => "ms-settings:display-advanced",
        "graphics" => "ms-settings:display-advancedgraphics",
        "gamemode" => "ms-settings:gaming-gamemode",
        "captures" => "ms-settings:gaming-captures",
        "power" => "ms-settings:powersleep",
        "startup" => "ms-settings:startupapps",
        "storage" => "ms-settings:storagesense",
        "core" => "windowsdefender://coreisolation",
        "notifications" => "ms-settings:notifications",
        _ => return Err("unknown page".into()),
    };
    Command::new("explorer.exe").arg(uri).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command(async)]
fn events() -> Res<Vec<Event>> {
    let t = fs::read_to_string(appdir()?.join("events.jsonl")).unwrap_or_default();
    Ok(t.lines().rev().filter_map(|l| serde_json::from_str(l).ok()).take(300).collect())
}
#[tauri::command(async)]
fn save_settings(app: AppHandle, value: Settings, autostart: bool) -> Res<()> {
    let known: Vec<&str> = throttle::CATEGORIES.iter().map(|(c, _)| *c).collect();
    let mut v = value;
    v.cats.retain(|c| known.contains(&c.as_str()));
    // Only plain program names; the guard still refuses games, anti-cheat and Windows.
    v.extra = v.extra.iter().map(|x| x.to_lowercase()).filter(|x| x.ends_with(".exe") && !x.contains(['\\', '/']) && x.len() < 80).collect();
    v.extra.sort();
    v.extra.dedup();
    v.keep_running = v.keep_running.iter().map(|x| x.to_lowercase()).filter(|x| x.ends_with(".exe") && !x.contains(['\\', '/']) && x.len() < 80).collect();
    v.keep_running.sort();
    v.keep_running.dedup();
    if !matches!(v.boost_mode.as_str(), "default" | "max_close" | "quiet") {
        v.boost_mode = "default".into();
    }
    {
        let _l = lock();
        save_json(&appdir()?.join("settings.json"), &v)?;
    }
    let m = app.autolaunch();
    if m.is_enabled().unwrap_or(false) != autostart {
        if autostart { m.enable() } else { m.disable() }.map_err(|e| e.to_string())?;
    }
    let _ = app.emit("changed", ());
    Ok(())
}

fn show(app: &AppHandle) {
    let app = app.clone();
    // Window creation must not run inside an event handler on Windows.
    std::thread::spawn(move || {
        let w = match app.get_webview_window("main") {
            Some(w) => w,
            None => {
                let Some(c) = app.config().app.windows.first().cloned() else { return };
                let built = tauri::WebviewWindowBuilder::from_config(&app, &c)
                    .and_then(|b| b.visible(true).build())
                    .or_else(|first_err| {
                        // If WebView2's default data folder is locked (0x800700AA / ERROR_BUSY),
                        // fall back to a per-process WebView2 folder so the UI always opens.
                        let fallback = appdir()
                            .unwrap_or_else(|_| std::env::temp_dir())
                            .join(format!("wv2_{}", std::process::id()));
                        let _ = fs::create_dir_all(&fallback);
                        tauri::WebviewWindowBuilder::from_config(&app, &c)
                            .and_then(|b| b.visible(true).data_directory(fallback).build())
                            .map_err(|_| first_err)
                    });
                match built {
                    Ok(w) => w,
                    Err(e) => {
                        log(&app, "warn", &format!("تعذّر فتح النافذة: {e}"));
                        return;
                    }
                }
            }
        };
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    });
}

static QUITTING: AtomicBool = AtomicBool::new(false);

fn main() {
    // A small helper process that returns the user to their desktop if the app crashes
    // while an isolated program has its own screen.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--boost-watchdog") {
        if let Some(p) = args.get(2).and_then(|p| p.parse().ok()) {
            hush::watchdog::run(p);
        }
        return;
    }
    if args.get(1).is_some_and(|a| a == "--hw-helper") {
        if let Some(p) = args.get(2).and_then(|p| p.parse().ok()) {
            hush::ipc::run_helper(p);
        }
        return;
    }
    migrate_from_merged();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--background"])))
        .manage(engine::Engine::default())
        .manage(TrayItem(Mutex::new(None)))
        .manage(update::Updates::default())
        .manage(ArtCache(Mutex::new(Default::default())))
        .manage(IconCache(Mutex::new(Default::default())))
        .manage(SensorsState(Mutex::new(hush::sensors::SensorHub::new())))
        .invoke_handler(tauri::generate_handler![
            snapshot, boost, running_apps, set_boost_mode, prog_icon, games, game_add, game_play, game_art, game_set_art, game_hide, game_reveal, game_remove, fan_headers_get, fan_headers_save, hw_restore_board_fans, hw_helper_start, hw_helper_status, hw_set_gpu_power, hw_set_gpu_fan, hw_restore_gpu_fan, hw_set_gpu_clocks, hw_confirm_gpu_clocks, hw_probe, boost_tools_status, gpu_capabilities, settings_advice, ab_evaluate, game_profile_get, game_profile_set, suggestion, tweaks_list, tweak_set, tweaks_restore, revert_all, diagnose, categories, open_page, reveal, events, save_settings, clean_status, clean_run, live_telemetry, update::update_check, update::update_install
        ])
        .setup(|app| {
            let h = app.handle().clone();
            let open = MenuItem::with_id(app, "open", "فتح Hush", true, None::<&str>)?;
            let toggle = MenuItem::with_id(app, "toggle", "تفعيل وضع اللعب الآن", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "إنهاء Hush", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &toggle, &quit])?;
            *app.state::<TrayItem>().0.lock().unwrap() = Some(toggle);
            TrayIconBuilder::with_id("hush")
                .icon(app.default_window_icon().ok_or("missing icon")?.clone())
                .tooltip("Hush")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => show(app),
                    "toggle" => {
                        let a = app.clone();
                        std::thread::spawn(move || {
                            let on = !engine::engine(&a).st.lock().unwrap().j.active;
                            engine::set_manual(&a, on);
                        });
                    }
                    "quit" => {
                        QUITTING.store(true, Ordering::Relaxed);
                        engine::shutdown(app);
                        app.exit(0)
                    }
                    _ => {}
                })
                .on_tray_icon_event(|t, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        show(t.app_handle())
                    }
                })
                .build(app)?;
            engine::recover(&h);
            engine::library(&h, true);
            engine::run(h.clone());
            update::start(h.clone());
            let args: Vec<String> = std::env::args().collect();
            if !args.iter().any(|a| a == "--background") {
                show(&h);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to start")
        .run(|app, e| match e {
            RunEvent::ExitRequested { api, .. } => {
                if settings().background && !QUITTING.load(Ordering::Relaxed) {
                    api.prevent_exit();
                }
            }
            RunEvent::Exit => engine::shutdown(app),
            _ => {}
        });
}
