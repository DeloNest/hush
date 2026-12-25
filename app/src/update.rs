//! Updates from GitHub Releases. The updater only installs files signed with the project's key,
//! and only newer versions.
use crate::{engine, log, safe, settings};
use hush::util::Res;
use serde::Serialize;
use std::{
    sync::{atomic::{AtomicBool, Ordering}, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub struct Updates {
    found: Mutex<Option<Update>>,
    busy: AtomicBool,
    told: Mutex<String>,
}

#[derive(Serialize)]
pub struct View {
    version: String,
    notes: String,
    busy: bool,
}

pub fn view(app: &AppHandle) -> Option<View> {
    let u = app.state::<Updates>();
    let f = u.found.lock().unwrap();
    f.as_ref().map(|x| View {
        version: safe(&x.version),
        notes: x.body.as_deref().unwrap_or("").chars().filter(|c| *c == '\n' || !c.is_control()).take(1500).collect(),
        busy: u.busy.load(Ordering::Relaxed),
    })
}

async fn look(app: &AppHandle) -> Res<bool> {
    let found = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    let u = app.state::<Updates>();
    let some = found.is_some();
    if let Some(v) = found.as_ref().map(|f| f.version.clone()) {
        let first = std::mem::replace(&mut *u.told.lock().unwrap(), v.clone()) != v;
        if first {
            log(app, "info", &format!("يتوفر تحديث {}", safe(&v)));
        }
    }
    *u.found.lock().unwrap() = found;
    let _ = app.emit("changed", ());
    Ok(some)
}

/// Installing closes Hisn, which ends game mode and isolated programs; never in the middle of either.
fn playing(app: &AppHandle) -> bool {
    engine::engine(app).st.lock().unwrap().j.active
}

async fn install(app: &AppHandle) -> Res<()> {
    if playing(app) {
        return Err("وضع اللعب يعمل الآن. حدّث بعد أن تنتهي من اللعب.".into());
    }
    let u = app.state::<Updates>();
    let Some(up) = u.found.lock().unwrap().clone() else { return Err("لا يوجد تحديث.".into()) };
    if u.busy.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    let _ = app.emit("changed", ());
    // download() verifies the signature before returning any bytes.
    let r = match up.download(|_, _| {}, || {}).await {
        Err(e) => Err(format!("لم يُثبّت التحديث: {}", safe(&e.to_string()))),
        Ok(_) if playing(app) => Err("بدأت لعبة أثناء التنزيل. حدّث بعد أن تنتهي.".into()),
        Ok(b) => {
            // The installer replaces Hisn; put Windows back first.
            engine::shutdown(app);
            up.install(b).map_err(|e| format!("لم يُثبّت التحديث: {}", safe(&e.to_string())))
        }
    };
    u.busy.store(false, Ordering::Relaxed);
    let _ = app.emit("changed", ());
    r
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> Res<bool> {
    look(&app).await.map_err(|_| "تعذّر البحث عن تحديث. تأكد من الإنترنت.".into())
}
#[tauri::command]
pub async fn update_install(app: AppHandle) -> Res<()> {
    install(&app).await
}

/// Shortly after start, then twice a day.
pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30));
        loop {
            if tauri::async_runtime::block_on(look(&app)).unwrap_or(false) {
                // Unattended installs wait until the window is closed and nobody is playing.
                for _ in 0..144 {
                    if settings().auto_update && app.get_webview_window("main").is_none() && !playing(&app) {
                        if let Err(e) = tauri::async_runtime::block_on(install(&app)) {
                            log(&app, "warn", &e);
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(300));
                }
            }
            std::thread::sleep(Duration::from_secs(12 * 3600));
        }
    });
}
