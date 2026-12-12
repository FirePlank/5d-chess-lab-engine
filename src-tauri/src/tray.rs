//! The tray icon. After the first setup the app has nothing to show, so it lives here: closing
//! the window hides it, the menu shows what the engine is doing, and Quit ends it.

use crate::state::{Shared, Status};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;

pub struct Tray {
    status: MenuItem<Wry>,
    pub autostart: CheckMenuItem<Wry>,
    last: std::sync::Mutex<String>,
}

pub fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

pub fn window_visible(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
        .unwrap_or(false)
}

/// A system notification.
pub fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

/// Start (or stop) the app when the user signs in to the computer.
pub fn set_autostart(app: &AppHandle, on: bool) {
    let l = app.autolaunch();
    let _ = if on { l.enable() } else { l.disable() };
    if let Some(shared) = app.try_state::<std::sync::Arc<Shared>>() {
        if let Some(t) = shared.tray.get() {
            let _ = t.autostart.set_checked(on);
        }
        shared.emit();
    }
}

pub fn autostart_enabled(app: &AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

/// The menu's status line and the icon's tooltip.
pub fn status_text(st: &Status) -> String {
    if let Some(d) = &st.download {
        let pct = (d.done * 100).checked_div(d.total).unwrap_or(0);
        return format!("Downloading {} ({pct}%)", d.label);
    }
    match (st.engine, st.relay) {
        ("missing", _) => "Getting Kairos".into(),
        ("failed", _) => "The engine is not running".into(),
        (_, "offline") => "Offline, trying again".into(),
        (_, "connecting") | ("starting", _) => "Connecting".into(),
        ("searching", _) => match &st.search {
            Some(s) if s.depth > 0 => format!("Analysing, depth {}", s.depth),
            _ => "Analysing".into(),
        },
        _ if st.pages > 0 => format!("Connected to {} tab{}", st.pages, if st.pages == 1 { "" } else { "s" }),
        _ => "Ready".into(),
    }
}

impl Tray {
    pub fn update(&self, app: &AppHandle, st: &Status) {
        let text = status_text(st);
        let mut last = self.last.lock().unwrap();
        if *last == text {
            return;
        }
        let _ = self.status.set_text(&text);
        if let Some(icon) = app.tray_by_id("main") {
            let _ = icon.set_tooltip(Some(format!("5D Chess Lab Engine: {text}")));
        }
        *last = text;
    }
}

pub fn build(app: &AppHandle) -> tauri::Result<Tray> {
    let status = MenuItem::with_id(app, "status", "Starting", false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open 5D Chess Lab Engine", true, None::<&str>)?;
    let autostart = CheckMenuItem::with_id(app, "autostart", "Start when I sign in", true, autostart_enabled(app), None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&status, &PredefinedMenuItem::separator(app)?, &open, &autostart, &PredefinedMenuItem::separator(app)?, &quit],
    )?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("5D Chess Lab Engine")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "open" => show_window(app),
            "autostart" => set_autostart(app, !autostart_enabled(app)),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(Tray { status, autostart, last: std::sync::Mutex::new(String::new()) })
}
