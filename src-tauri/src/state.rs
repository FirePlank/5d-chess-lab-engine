//! What the app shares between the window, the engine thread and the relay task.

use crate::config::Config;
use crate::engine::EngineMsg;
use crate::relay::RelayCmd;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::Instant;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc::UnboundedSender;

/// The site the pairing link opens. `FIVED_LAB_SITE` points it elsewhere (a local copy).
pub fn site_url() -> String {
    let s = std::env::var("FIVED_LAB_SITE").unwrap_or_else(|_| "https://fireplank.github.io/5d-chess-lab/".into());
    if s.ends_with('/') { s } else { s + "/" }
}

/// A download in progress, as the window shows it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub label: String,
    pub done: u64,
    pub total: u64,
}

/// The engine's current search, as the window shows it.
#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchView {
    pub depth: u32,
    /// Score from the side to move's view: centipawns (engine scale) or mate in n.
    pub cp: Option<i64>,
    pub mate: Option<i64>,
    pub nps: u64,
    pub nodes: u64,
    /// The start of the best line (5DUCI actions).
    pub pv: String,
    pub multipv: u32,
    pub threads: u32,
    pub hash: u32,
    /// A game against the engine: the window hides the engine's line and score.
    pub game: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// "connecting", "online" or "offline".
    pub relay: &'static str,
    pub relay_error: Option<String>,
    /// Pages of the site that have this engine open now.
    pub pages: usize,
    /// "missing" (nothing installed yet), "starting", "ready", "searching" or "failed".
    pub engine: &'static str,
    pub engine_error: Option<String>,
    /// What runs: "Kairos 2.0.0", or the custom executable's own name.
    pub engine_name: String,
    /// The site's rule variants the engine searches (`option name RuleVariants`), e.g. atomic.
    pub variants: Vec<String>,
    /// "AVX2", "compatible", "native" or "custom".
    pub engine_build: String,
    /// A newer Kairos release than the installed one (its version, "2.1.0").
    pub engine_update: Option<String>,
    /// A newer version of this app.
    pub app_update: Option<String>,
    pub download: Option<Download>,
    /// The last download or update check that failed.
    pub update_error: Option<String>,
    pub search: Option<SearchView>,
    pub searches: u64,
}

impl Default for Status {
    fn default() -> Self {
        Status {
            relay: "connecting",
            relay_error: None,
            pages: 0,
            engine: "starting",
            engine_error: None,
            engine_name: String::new(),
            variants: Vec::new(),
            engine_build: String::new(),
            engine_update: None,
            app_update: None,
            download: None,
            update_error: None,
            search: None,
            searches: 0,
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub config: Config,
    pub status: Status,
    pub cores: u32,
    pub connect_url: String,
    pub app_version: &'static str,
    pub max_hash_limit: u32,
    /// The app starts when the user signs in.
    pub autostart: bool,
}

pub struct Shared {
    pub app: AppHandle,
    pub config_file: PathBuf,
    pub config: Mutex<Config>,
    pub status: Mutex<Status>,
    pub engine: Sender<EngineMsg>,
    pub relay: UnboundedSender<RelayCmd>,
    /// Where downloaded Kairos builds live (the app's data directory).
    pub data_dir: PathBuf,
    pub installed: Mutex<Option<crate::kairos::Installed>>,
    /// The app update found by the last check, ready to install.
    pub pending_update: Mutex<Option<tauri_plugin_updater::Update>>,
    pub tray: std::sync::OnceLock<crate::tray::Tray>,
    last_emit: Mutex<Option<Instant>>,
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

impl Shared {
    pub fn new(app: AppHandle, config_file: PathBuf, data_dir: PathBuf, config: Config, engine: Sender<EngineMsg>, relay: UnboundedSender<RelayCmd>) -> Shared {
        let installed = crate::kairos::load_installed(&data_dir);
        Shared {
            app,
            config_file,
            config: Mutex::new(config),
            status: Mutex::new(Status::default()),
            engine,
            relay,
            data_dir,
            installed: Mutex::new(installed),
            pending_update: Mutex::new(None),
            tray: std::sync::OnceLock::new(),
            last_emit: Mutex::new(None),
        }
    }

    pub fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    /// The link that adds this engine to the site in the browser it opens in.
    pub fn connect_url(&self) -> String {
        let c = self.config();
        format!(
            "{}#/analysis?engine={}&name={}&threads={}&hash={}",
            site_url(),
            c.id,
            enc(&c.name),
            c.max_threads,
            c.max_hash
        )
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            config: self.config(),
            status: self.status.lock().unwrap().clone(),
            cores: crate::config::cores(),
            connect_url: self.connect_url(),
            app_version: env!("CARGO_PKG_VERSION"),
            max_hash_limit: crate::config::MAX_HASH_LIMIT,
            autostart: crate::tray::autostart_enabled(&self.app),
        }
    }

    /// Change the status and tell the window (`force`: at once; otherwise at most 8 times a second,
    /// the search's progress).
    pub fn update(&self, force: bool, f: impl FnOnce(&mut Status)) {
        let st = {
            let mut st = self.status.lock().unwrap();
            f(&mut st);
            st.clone()
        };
        // Outside the lock: the menu is the main thread's, which may be waiting for it.
        if let Some(t) = self.tray.get() {
            t.update(&self.app, &st);
        }
        let mut last = self.last_emit.lock().unwrap();
        if !force && last.is_some_and(|t| t.elapsed().as_millis() < 125) {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        let _ = self.app.emit("state", self.snapshot());
    }

    /// Tell the user about `body` with a system notification while the window is hidden.
    pub fn notify_if_hidden(&self, title: &str, body: &str) {
        if !crate::tray::window_visible(&self.app) {
            crate::tray::notify(&self.app, title, body);
        }
    }

    pub fn emit(&self) {
        self.update(true, |_| {});
    }
}
