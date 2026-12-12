//! 5D Chess Lab Engine: runs Kairos natively on this computer for the analysis board of
//! 5D Chess Lab (https://fireplank.github.io/5d-chess-lab/), as lichess's external engine app
//! does for Stockfish.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod engine;
mod kairos;
mod relay;
mod state;
mod tray;

use config::Config;
use state::{Shared, Snapshot};
use std::sync::Arc;
use std::time::Duration;
use tauri::{Manager, RunEvent, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::UpdaterExt;

type App<'a> = State<'a, Arc<Shared>>;

#[tauri::command]
fn snapshot(shared: App) -> Snapshot {
    shared.snapshot()
}

/// Change the name or the limits offered to the site.
#[tauri::command]
fn set_settings(shared: App, name: Option<String>, max_threads: Option<u32>, max_hash: Option<u32>) -> Snapshot {
    let changed = {
        let mut c = shared.config.lock().unwrap();
        let before = (c.name.clone(), c.max_threads, c.max_hash);
        if let Some(n) = name {
            c.name = n;
        }
        if let Some(t) = max_threads {
            c.max_threads = t;
        }
        if let Some(h) = max_hash {
            c.max_hash = h;
        }
        c.sanitize();
        c.save(&shared.config_file);
        before != (c.name.clone(), c.max_threads, c.max_hash)
    };
    if changed {
        // Pages see the new limits in the app's status.
        let _ = shared.relay.send(relay::RelayCmd::Send(relay::status_message(&shared)));
    }
    shared.emit();
    shared.snapshot()
}

/// Open the pairing link in the default browser.
#[tauri::command]
fn connect(shared: App) -> Result<(), String> {
    shared.app.opener().open_url(shared.connect_url(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_url(shared: App, url: String) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("only web links".into());
    }
    shared.app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// Run a 5DUCI executable of the user's choosing instead of the downloaded Kairos.
#[tauri::command]
async fn choose_engine(shared: App<'_>) -> Result<Snapshot, String> {
    let picked = shared.app.dialog().file().set_title("Choose a 5DUCI engine").blocking_pick_file();
    if let Some(path) = picked.and_then(|p| p.into_path().ok()) {
        {
            let mut c = shared.config.lock().unwrap();
            c.engine_path = Some(path.to_string_lossy().to_string());
            c.save(&shared.config_file);
        }
        let _ = shared.engine.send(engine::EngineMsg::Restart);
    }
    Ok(shared.snapshot())
}

/// Back to the downloaded Kairos.
#[tauri::command]
fn use_kairos(shared: App) -> Snapshot {
    {
        let mut c = shared.config.lock().unwrap();
        c.engine_path = None;
        c.save(&shared.config_file);
    }
    let _ = shared.engine.send(engine::EngineMsg::Restart);
    shared.snapshot()
}

/// A new id: browsers paired with the old one no longer reach this engine.
#[tauri::command]
fn new_id(shared: App) -> Snapshot {
    {
        let mut c = shared.config.lock().unwrap();
        c.id = config::new_id();
        c.save(&shared.config_file);
    }
    let _ = shared.relay.send(relay::RelayCmd::Reconnect);
    shared.emit();
    shared.snapshot()
}

/// Start the app when the user signs in, or not.
#[tauri::command]
fn set_autostart(shared: App, on: bool) -> Snapshot {
    tray::set_autostart(&shared.app, on);
    shared.snapshot()
}

/// Install the newest Kairos release now.
#[tauri::command]
async fn update_engine(shared: App<'_>) -> Result<(), String> {
    let shared = shared.inner().clone();
    kairos::update(&shared).await
}

/// Look for newer Kairos and app releases (also done at start and every few hours).
#[tauri::command]
async fn check_updates(shared: App<'_>) -> Result<(), String> {
    let shared = shared.inner().clone();
    check_all(&shared).await;
    Ok(())
}

/// Download and install the newer app, then start it again.
#[tauri::command]
async fn update_app(shared: App<'_>) -> Result<(), String> {
    let update = shared.pending_update.lock().unwrap().take().ok_or("No update is waiting")?;
    let label = format!("5D Chess Lab Engine {}", update.version);
    let s2 = shared.inner().clone();
    let mut done = 0u64;
    let r = update
        .download_and_install(
            move |chunk, total| {
                done += chunk as u64;
                let d = done;
                s2.update(false, |s| s.download = Some(state::Download { label: label.clone(), done: d, total: total.unwrap_or(0) }));
            },
            || {},
        )
        .await;
    if let Err(e) = r {
        shared.update(true, |s| {
            s.download = None;
            s.update_error = Some(format!("The update failed: {e}"));
        });
        return Err(e.to_string());
    }
    shared.app.restart();
}

async fn check_app(shared: &Arc<Shared>) {
    let Ok(updater) = shared.app.updater() else { return };
    match updater.check().await {
        Ok(Some(u)) => {
            let v = u.version.clone();
            *shared.pending_update.lock().unwrap() = Some(u);
            let known = shared.status.lock().unwrap().app_update.as_deref() == Some(v.as_str());
            shared.update(true, |s| s.app_update = Some(v.clone()));
            if !known {
                shared.notify_if_hidden(
                    &format!("5D Chess Lab Engine {v} is available"),
                    "Open the app from the tray to update it.",
                );
            }
        }
        Ok(None) => shared.update(true, |s| s.app_update = None),
        // A failed app check stays quiet: the engine check reports being offline.
        Err(_) => {}
    }
}

async fn check_all(shared: &Arc<Shared>) {
    kairos::check(shared).await;
    check_app(shared).await;
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| tray::show_window(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--minimized"])))
        .setup(|app| {
            let handle = app.handle().clone();
            let config_dir = app.path().app_config_dir()?;
            let data_dir = app.path().app_data_dir()?;
            let config_file = config::config_path(config_dir);
            let config = Config::load(&config_file);
            config.save(&config_file);
            let (engine_tx, engine_rx) = std::sync::mpsc::channel();
            let (relay_tx, relay_rx) = tokio::sync::mpsc::unbounded_channel();
            let shared = Arc::new(Shared::new(handle, config_file, data_dir, config, engine_tx.clone(), relay_tx));
            app.manage(shared.clone());
            let _ = shared.tray.set(tray::build(app.handle())?);
            if let Some(w) = app.get_webview_window("main") {
                // Started at sign-in: straight to the tray.
                if !std::env::args().any(|a| a == "--minimized") {
                    let _ = w.show();
                }
                // Closing the window keeps the app (and the engine) running in the tray.
                let shared = shared.clone();
                let win = w.clone();
                w.on_window_event(move |e| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                        api.prevent_close();
                        let _ = win.hide();
                        let first = {
                            let mut c = shared.config.lock().unwrap();
                            let first = !c.tray_hint_shown;
                            c.tray_hint_shown = true;
                            c.save(&shared.config_file);
                            first
                        };
                        if first {
                            tray::notify(
                                &shared.app,
                                "Still running in the tray",
                                "The engine stays available to 5D Chess Lab. To quit, right-click the tray icon.",
                            );
                        }
                    }
                });
            }
            {
                let shared = shared.clone();
                std::thread::Builder::new().name("engine".into()).spawn(move || engine::run(shared, engine_tx, engine_rx))?;
            }
            tauri::async_runtime::spawn(relay::run(shared.clone(), relay_rx));
            tauri::async_runtime::spawn(async move {
                loop {
                    check_all(&shared).await;
                    // Until Kairos is installed, try again every half minute; then every 6 hours.
                    let missing = shared.installed.lock().unwrap().is_none();
                    tokio::time::sleep(Duration::from_secs(if missing { 30 } else { 6 * 3600 })).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            set_settings,
            connect,
            open_url,
            choose_engine,
            use_kairos,
            new_id,
            update_engine,
            check_updates,
            update_app,
            set_autostart
        ])
        .build(tauri::generate_context!())
        .expect("error while starting 5D Chess Lab Engine")
        .run(|app, event| {
            if let RunEvent::Exit = event
                && let Some(shared) = app.try_state::<Arc<Shared>>()
            {
                // Stop the engine process with the app.
                let _ = shared.engine.send(engine::EngineMsg::Quit);
                std::thread::sleep(Duration::from_millis(300));
            }
        });
}
