//! The only place in Hush that opens another process.
//!
//! A process is opened only when every check passes: it is an ordinary background app on the
//! allowlist, it is not a game, launcher, anti-cheat, driver helper or system process, and it does
//! not live inside a game folder. When in doubt, it is refused. A test fails the build if
//! `OpenProcess` appears in any other file.
use crate::{hardware, procs::Proc, profiles::GamePriority, util::*};
use std::path::PathBuf;
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree, FILETIME, HANDLE},
    Security::{
        Authorization::ConvertSidToStringSidW, GetTokenInformation, TokenElevation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    },
    System::Threading::{
        GetCurrentProcess, GetPriorityClass, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        SetPriorityClass, TerminateProcess, WaitForSingleObject, ABOVE_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
        INFINITE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    },
};

pub struct Handle(HANDLE);
impl Handle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Never opened, whatever the allowlist says. Matched as a prefix of the lower-case image name.
const PROTECTED: &[&str] = &[
    // anti-cheat
    "easyanticheat", "eac_", "eaanticheat", "beservice", "battleye", "be_", "bedaisy", "vgc", "vgk", "vgtray", "vanguard", "faceit",
    "javelin", "xigncode", "xxd-", "gameguard", "gamemon", "npggsvc", "nprotect", "ricochet", "atvi-", "denuvo", "mhyprot", "acepanel", "sguard",
    "pnkbstr", "punkbuster", "zakynthos", "wellbia", "uncheater",
    // launchers and their helpers
    "steam", "gameoverlayui", "epicgames", "epicweb", "epiconlineservices", "eosoverlay", "battle.net", "blizzard", "agent.exe", "eadesktop",
    "eabackground", "eaconnect", "origin", "upc.exe", "ubisoft", "uplay", "riotclient", "leagueclient", "galaxyclient", "gog", "xboxpcapp",
    "gamingservices", "gamebar", "gameinput", "rockstar", "launcher", "playnite", "heroic",
    // things the player hears, sees or talks through
    "discord", "teamspeak", "ts3client", "mumble", "obs64", "obs32", "audiodg", "nvcontainer", "nvdisplay", "nvidia", "nvsphelper",
    "amdrs", "radeonsoftware", "atiecl", "atieclxx", "igfx", "intelgraphics", "nahimic", "rtk", "realtek", "sonic", "voicemeeter", "ghub", "lghub", "icue",
    "razer", "steelseries", "armourycrate", "msiafterburner", "rtss",
    // Windows
    "explorer", "dwm", "csrss", "lsass", "winlogon", "services", "svchost", "smss", "wininit", "system", "registry", "fontdrvhost", "ctfmon",
    "sihost", "taskhostw", "runtimebroker", "msmpeng", "mssense", "mpcmdrun", "nissrv", "securityhealth", "smartscreen", "msedgewebview2", "searchhost",
    "startmenuexperiencehost", "shellexperiencehost", "textinputhost", "lockapp", "audiosrv", "conhost", "dllhost", "wudfhost", "spoolsv",
    // ourselves
    "hush", "hisn",
];

pub fn protected(lname: &str) -> bool {
    PROTECTED.iter().any(|p| lname.starts_with(p))
}

pub enum Intent {
    /// Ease a background app. Needs the allowlist.
    Throttle,
    /// Undo our own change. The process must be the very one we changed.
    Restore { created: u64 },
}

/// `allowed` is the allowlist check; `game_dirs` are folders that hold games (lower case, trailing backslash).
pub fn open(p: &Proc, intent: Intent, allowed: &dyn Fn(&str) -> bool, game_dirs: &[String]) -> Res<Handle> {
    let lname = p.lname();
    if p.pid <= 4 || p.pid == std::process::id() {
        return Err("system".into());
    }
    if protected(&lname) {
        return Err("protected".into());
    }
    let path = p.path.as_ref().ok_or("unknown path")?;
    let key = path_key(path);
    if game_dirs.iter().any(|d| key.starts_with(d.as_str())) {
        return Err("inside a game folder".into());
    }
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    if key.starts_with(&dir_key(&PathBuf::from(windir))) {
        return Err("Windows component".into());
    }
    if matches!(intent, Intent::Throttle) && !allowed(&lname) {
        return Err("not on the allowlist".into());
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, p.pid) };
    if h.is_null() {
        return Err("access denied".into());
    }
    let h = Handle(h);
    // The id may have been reused since the list was read.
    if image_of(&h).map(|x| path_key(&x)) != Some(key) {
        return Err("process changed".into());
    }
    if let Intent::Restore { created: c } = intent {
        if created(&h)? != c {
            return Err("process changed".into());
        }
    }
    Ok(h)
}

/// Critical Windows, driver, anti-cheat, launcher, and Hush processes that are NEVER closed
/// even in Max/Close mode. User companion apps (Discord, Spotify, VoiceMeeter, OBS, browsers)
/// are controlled by the user's `keep_running` list instead.
const CRITICAL_NO_CLOSE: &[&str] = &[
    // anti-cheat
    "easyanticheat", "eac_", "eaanticheat", "beservice", "battleye", "be_", "bedaisy", "vgc", "vgk", "vgtray", "vanguard", "faceit",
    "javelin", "xigncode", "xxd-", "gameguard", "gamemon", "npggsvc", "nprotect", "ricochet", "atvi-", "denuvo", "mhyprot", "acepanel", "sguard",
    "pnkbstr", "punkbuster", "zakynthos", "wellbia", "uncheater",
    // launchers and their helpers
    "steam", "gameoverlayui", "epicgames", "epicweb", "epiconlineservices", "eosoverlay", "battle.net", "blizzard", "agent.exe", "eadesktop",
    "eabackground", "eaconnect", "origin", "upc.exe", "ubisoft", "uplay", "riotclient", "leagueclient", "galaxyclient", "gog", "xboxpcapp",
    "gamingservices", "gamebar", "gameinput", "rockstar", "launcher", "playnite", "heroic",
    // drivers & hardware services (never kill display/audio/driver daemons)
    "audiodg", "nvcontainer", "nvdisplay", "nvidia", "nvsphelper", "amdrs", "radeonsoftware", "atiecl", "atieclxx", "igfx", "intelgraphics",
    "nahimic", "rtk", "realtek", "sonic", "ghub", "lghub", "icue", "razer", "steelseries", "armourycrate", "msiafterburner", "rtss",
    // VPNs & networking tunnels (closing these breaks internet/game connectivity!)
    "cloudflared", "warp-svc", "cloudflare", "zerotier", "wireguard", "tailscale", "openvpn", "nordvpn", "expressvpn", "protonvpn", "mullvad",
    "exitlag", "mudfish", "hamachi", "radmin", "clash", "v2ray",
    // Work / creative / recording apps where force-closing risks losing unsaved user work
    "winword", "excel", "powerpnt", "onenote", "outlook", "olk.exe", "code.exe", "devenv", "idea64", "pycharm64", "antigravity",
    "notepad++", "sublime_text", "photoshop", "premiere", "afterfx", "davinci", "blender", "obs64", "obs32",
    // Windows OS & security
    "explorer", "dwm", "csrss", "lsass", "winlogon", "services", "svchost", "smss", "wininit", "system", "registry", "fontdrvhost", "ctfmon",
    "sihost", "taskhostw", "runtimebroker", "msmpeng", "mssense", "mpcmdrun", "nissrv", "securityhealth", "smartscreen", "msedgewebview2", "searchhost",
    "startmenuexperiencehost", "shellexperiencehost", "textinputhost", "lockapp", "audiosrv", "conhost", "dllhost", "wudfhost", "spoolsv",
    "taskmgr", "cmd.exe", "powershell", "pwsh", "windowsterminal", "openconsole",
    // ourselves
    "hush", "hisn",
];

pub fn critical_no_close(lname: &str) -> bool {
    CRITICAL_NO_CLOSE.iter().any(|p| lname.starts_with(p))
}

/// Returns true if a running process is a user-level background app eligible to appear in the
/// Keep-Running picker and be safely closed in Max/Close mode if the user did NOT keep it.
pub fn is_closable_user_app(p: &Proc, game_dirs: &[String], active_game_pids: &[u32]) -> bool {
    let lname = p.lname();
    if p.pid <= 4 || p.pid == std::process::id() || active_game_pids.contains(&p.pid) {
        return false;
    }
    if critical_no_close(&lname) {
        return false;
    }
    let Some(path) = p.path.as_ref() else {
        return false;
    };
    let key = path_key(path);
    if game_dirs.iter().any(|d| key.starts_with(d.as_str())) {
        return false;
    }
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    if key.starts_with(&dir_key(&PathBuf::from(windir))) {
        return false;
    }
    // Never touch Windows system services under System32 / ProgramData\Microsoft\Windows Defender.
    if key.contains("\\windows defender\\") || key.contains("\\microsoft\\edgewebview\\") {
        return false;
    }
    true
}

/// Safely closes a windowed desktop background app in Max/Close mode.
/// - Respects `keep_running`, `game_dirs`, `active_game_pids`, and all critical OS/driver/VPN/work/anti-cheat protections.
/// - NEVER force-kills (`TerminateProcess`) desktop apps: sends graceful `WM_CLOSE` ONLY and waits up to 1.5s.
///   If an app has unsaved work or ignores `WM_CLOSE`, it is left open safely (caller can throttle it instead).
/// - NEVER closes headless background services (processes without a visible top-level window).
pub fn close_background_app(
    p: &Proc,
    keep_running: &[String],
    game_dirs: &[String],
    active_game_pids: &[u32],
) -> Res<()> {
    let lname = p.lname();
    if keep_running.iter().any(|k| k.eq_ignore_ascii_case(&lname)) {
        return Err("kept by user".into());
    }
    if !is_closable_user_app(p, game_dirs, active_game_pids) {
        return Err("protected".into());
    }

    // Graceful WM_CLOSE ONLY on visible top-level windows owned by this PID (never force-kill!).
    let sent_wm_close = send_wm_close_to_pid(p.pid);
    if !sent_wm_close {
        return Err("no visible window (service/helper left alone)".into());
    }

    let path = p.path.as_ref().ok_or("unknown path")?;
    let key = path_key(path);
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, p.pid) };
    if h.is_null() {
        return Ok(());
    }
    let h = Handle(h);
    if image_of(&h).map(|x| path_key(&x)) != Some(key) {
        return Ok(());
    }
    // Wait up to 1500ms for a clean, data-safe exit. If it stays open (e.g., unsaved work dialog), do NOT kill it.
    let waited = unsafe { WaitForSingleObject(h.0, 1500) };
    if waited == 0 {
        Ok(())
    } else {
        Err("app declined graceful close (kept safe)".into())
    }
}

fn send_wm_close_to_pid(target_pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{BOOL, HWND, LPARAM},
        UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE},
    };
    struct Ctx {
        pid: u32,
        sent: bool,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == ctx.pid && IsWindowVisible(hwnd) != 0 && PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 {
            ctx.sent = true;
        }
        1
    }
    let mut ctx = Ctx { pid: target_pid, sent: false };
    unsafe { EnumWindows(Some(cb), &mut ctx as *mut Ctx as LPARAM) };
    ctx.sent
}

/// Ends a program the user asked to restart isolated. The same refusals as `open` apply
/// (games, launchers, anti-cheat, Windows), and only the exact file the user picked.
pub fn terminate(p: &Proc, expected: &std::path::Path, game_dirs: &[String]) -> Res<()> {
    let lname = p.lname();
    if p.pid <= 4 || p.pid == std::process::id() || protected(&lname) {
        return Err("protected".into());
    }
    let path = p.path.as_ref().ok_or("unknown path")?;
    let key = path_key(path);
    if key != path_key(expected) {
        return Err("not the chosen program".into());
    }
    if game_dirs.iter().any(|d| key.starts_with(d.as_str())) {
        return Err("inside a game folder".into());
    }
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    if key.starts_with(&dir_key(&PathBuf::from(windir))) {
        return Err("Windows component".into());
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, p.pid) };
    if h.is_null() {
        return Err("access denied".into());
    }
    let h = Handle(h);
    if image_of(&h).map(|x| path_key(&x)) != Some(key) {
        return Err("process changed".into());
    }
    if unsafe { TerminateProcess(h.0, 1) } == 0 {
        return Err("could not stop it".into());
    }
    Ok(())
}

/// Opens an offline, non-anti-cheat game process strictly to adjust its CPU priority class
/// (Above Normal or High; NEVER Realtime). Refuses protected processes and any game with anti-cheat.
pub fn open_game_priority(p: &Proc, expected_exe: &std::path::Path) -> Res<Handle> {
    let lname = p.lname();
    if p.pid <= 4 || p.pid == std::process::id() || protected(&lname) {
        return Err("protected".into());
    }
    if hardware::has_anti_cheat(expected_exe) {
        return Err("anti-cheat detected: monitor-only mode enforced".into());
    }
    let path = p.path.as_ref().ok_or("unknown path")?;
    let key = path_key(path);
    if key != path_key(expected_exe) {
        return Err("not the game executable".into());
    }
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    if key.starts_with(&dir_key(&PathBuf::from(windir))) {
        return Err("Windows component".into());
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, p.pid) };
    if h.is_null() {
        return Err("access denied".into());
    }
    let h = Handle(h);
    if image_of(&h).map(|x| path_key(&x)) != Some(key) {
        return Err("process changed".into());
    }
    Ok(h)
}

/// Applies AboveNormal or High priority (never Realtime). Returns the previous priority class.
pub fn apply_game_priority(h: &Handle, level: GamePriority) -> Res<u32> {
    let target = match level {
        GamePriority::Default => return Err("default priority requested".into()),
        GamePriority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
        GamePriority::High => HIGH_PRIORITY_CLASS,
    };
    let prev = unsafe { GetPriorityClass(h.0) };
    if prev == 0 {
        return Err("could not read priority".into());
    }
    if prev == target {
        return Ok(prev);
    }
    if unsafe { SetPriorityClass(h.0, target) } == 0 {
        return Err("could not set priority".into());
    }
    Ok(prev)
}

/// Restores a game process's original priority class if it still matches `created`.
pub fn restore_game_priority(p: &Proc, created_time: u64, orig_prior: u32) -> bool {
    if p.pid <= 4 || p.pid == std::process::id() || protected(&p.lname()) || orig_prior == 0 {
        return false;
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, p.pid) };
    if h.is_null() {
        return false;
    }
    let h = Handle(h);
    if created(&h).ok() != Some(created_time) {
        return false;
    }
    unsafe { SetPriorityClass(h.0, orig_prior) != 0 }
}

/// Returns the current process user's SID string (e.g. `S-1-5-21-...`) for per-user Named Pipe DACLs.
pub fn current_user_sid() -> Res<String> {
    use std::ptr::null_mut;
    unsafe {
        let mut tok: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return Err("OpenProcessToken failed".into());
        }
        let mut needed = 0u32;
        GetTokenInformation(tok, TokenUser, null_mut(), 0, &mut needed);
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr() as _, needed, &mut needed) != 0;
        CloseHandle(tok);
        if !ok {
            return Err("GetTokenInformation(TokenUser) failed".into());
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s_ptr = null_mut();
        if ConvertSidToStringSidW(tu.User.Sid, &mut s_ptr) == 0 {
            return Err("ConvertSidToStringSidW failed".into());
        }
        let mut n = 0usize;
        while *s_ptr.add(n) != 0 {
            n += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s_ptr, n));
        LocalFree(s_ptr as _);
        Ok(sid)
    }
}

/// Returns true if the current process is running elevated (Administrator).
pub fn is_elevated() -> bool {
    use std::ptr::null_mut;
    unsafe {
        let mut tok: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let (mut v, mut n) = (0u32, 0u32);
        let ok = GetTokenInformation(tok, TokenElevation, &mut v as *mut _ as _, 4, &mut n) != 0;
        CloseHandle(tok);
        ok && v != 0
    }
}

/// Blocks until `pid` exits. Used solely by the standalone boost watchdog to restore
/// journaled settings if the main Hisn process is forcefully terminated.
pub fn wait_exit(pid: u32) -> bool {
    if pid <= 4 {
        return false;
    }
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if h.is_null() {
        return true; // Already exited or inaccessible
    }
    let h = Handle(h);
    unsafe { WaitForSingleObject(h.0, INFINITE) };
    true
}

fn image_of(h: &Handle) -> Option<PathBuf> {
    let mut b = vec![0u16; 1024];
    let mut n = b.len() as u32;
    (unsafe { QueryFullProcessImageNameW(h.0, 0, b.as_mut_ptr(), &mut n) } != 0).then(|| PathBuf::from(String::from_utf16_lossy(&b[..n as usize])))
}

/// Creation time; with the id it names one process for its whole life.
pub fn created(h: &Handle) -> Res<u64> {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    if unsafe { GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u) } == 0 {
        return Err("no process times".into());
    }
    Ok(((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_process_only_here() {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for dir in [src.join("src"), src.join("../app/src")] {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let t = std::fs::read_to_string(e.path()).unwrap_or_default();
                if e.file_name() != "guard.rs" {
                    for bad in ["OpenProcess", "NtOpenProcess", "DuplicateHandle", "WriteProcessMemory", "ReadProcessMemory", "CreateRemoteThread", "EmptyWorkingSet"] {
                        assert!(!t.contains(bad), "{bad} used in {}", e.path().display());
                    }
                }
            }
        }
    }

    #[test]
    fn allowlist_never_protected() {
        for (_, names) in crate::throttle::CATEGORIES {
            for n in *names {
                assert!(!protected(n), "{n} is both allowed and protected");
            }
        }
    }

    #[test]
    fn refuses_games_and_anticheat() {
        let p = |name: &str, path: &str| Proc { pid: 999_999, ppid: 0, name: name.into(), path: Some(path.into()) };
        let yes = |_: &str| true;
        let games = vec!["d:\\steamlibrary\\steamapps\\common\\".to_string()];
        for (n, path) in [
            ("EasyAntiCheat.exe", "C:\\Program Files (x86)\\EasyAntiCheat\\EasyAntiCheat.exe"),
            ("BEService.exe", "C:\\Program Files (x86)\\Common Files\\BattlEye\\BEService.exe"),
            ("vgc.exe", "C:\\Program Files\\Riot Vanguard\\vgc.exe"),
            ("steam.exe", "C:\\Program Files (x86)\\Steam\\steam.exe"),
            ("chrome.exe", "D:\\SteamLibrary\\steamapps\\common\\Game\\chrome.exe"),
            ("explorer.exe", "C:\\Windows\\explorer.exe"),
        ] {
            assert!(open(&p(n, path), Intent::Throttle, &yes, &games).is_err(), "{n} was not refused");
        }
    }

    #[test]
    fn close_background_app_refuses_kept_and_protected() {
        let p = |pid: u32, name: &str, path: &str| Proc { pid, ppid: 0, name: name.into(), path: Some(path.into()) };
        let keep = vec!["discord.exe".into(), "spotify.exe".into()];
        let games = vec!["d:\\games\\".to_string()];
        let active_pids = vec![4242];
        assert!(close_background_app(&p(100, "Discord.exe", "C:\\Users\\x\\AppData\\Local\\Discord\\Discord.exe"), &keep, &games, &active_pids).is_err());
        assert!(close_background_app(&p(101, "Spotify.exe", "C:\\Users\\x\\AppData\\Roaming\\Spotify\\Spotify.exe"), &keep, &games, &active_pids).is_err());
        assert!(close_background_app(&p(4242, "MyGame.exe", "C:\\Random\\MyGame.exe"), &keep, &games, &active_pids).is_err());
        assert!(close_background_app(&p(102, "hush-app.exe", "C:\\Program Files\\Hush\\hush-app.exe"), &keep, &games, &active_pids).is_err());
        assert!(close_background_app(&p(103, "steam.exe", "C:\\Program Files (x86)\\Steam\\steam.exe"), &keep, &games, &active_pids).is_err());
        assert!(close_background_app(&p(104, "EasyAntiCheat.exe", "C:\\EAC\\EasyAntiCheat.exe"), &keep, &games, &active_pids).is_err());
        assert!(close_background_app(&p(105, "notepad.exe", "C:\\Windows\\System32\\notepad.exe"), &keep, &games, &active_pids).is_err());
        assert!(close_background_app(&p(106, "helper.exe", "D:\\Games\\CoD\\helper.exe"), &keep, &games, &active_pids).is_err());
        // VPNs and creative/work apps must NEVER be closable even if not in keep_running
        assert!(!is_closable_user_app(&p(107, "cloudflared.exe", "C:\\Program Files\\Cloudflare\\cloudflared.exe"), &games, &active_pids));
        assert!(!is_closable_user_app(&p(108, "zerotier-one.exe", "C:\\ProgramData\\ZeroTier\\zerotier-one.exe"), &games, &active_pids));
        assert!(!is_closable_user_app(&p(109, "WINWORD.EXE", "C:\\Program Files\\Microsoft Office\\WINWORD.EXE"), &games, &active_pids));
        assert!(!is_closable_user_app(&p(110, "Code.exe", "C:\\Users\\x\\AppData\\Local\\Programs\\VS Code\\Code.exe"), &games, &active_pids));
    }
}
