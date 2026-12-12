//! The app's settings, kept as JSON in the platform's config directory.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Most memory the app offers the site, in MB (32 GB).
pub const MAX_HASH_LIMIT: u32 = 32768;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// The engine's secret id: the site and the app meet on the channel `xeng-<id>`. Anyone
    /// with it can use this engine, so it is only ever shown in the pairing link.
    pub id: String,
    /// The engine's name on the site.
    pub name: String,
    /// The most threads and memory (MB) a page may ask for.
    pub max_threads: u32,
    pub max_hash: u32,
    /// A 5DUCI engine to run instead of the downloaded Kairos.
    pub engine_path: Option<String>,
    /// The "still running in the tray" notice was shown once.
    pub tray_hint_shown: bool,
}

pub fn cores() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4)
}

pub fn new_id() -> String {
    const A: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("system random numbers");
    bytes.iter().map(|b| A[*b as usize % A.len()] as char).collect()
}

fn host_name() -> String {
    let h = gethostname::gethostname().to_string_lossy().trim().to_string();
    if h.is_empty() { "this computer".into() } else { h }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            id: new_id(),
            name: format!("Kairos on {}", host_name()),
            max_threads: cores(),
            max_hash: 2048,
            engine_path: None,
            tray_hint_shown: false,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Config {
        let mut c: Config = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        c.sanitize();
        c
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }

    pub fn sanitize(&mut self) {
        if self.id.len() < 20 || !self.id.chars().all(|c| c.is_ascii_alphanumeric()) {
            self.id = new_id();
        }
        self.name = self.name.chars().filter(|c| !c.is_control()).take(60).collect::<String>().trim().to_string();
        if self.name.is_empty() {
            self.name = format!("Kairos on {}", host_name());
        }
        self.max_threads = self.max_threads.clamp(1, cores().max(1));
        self.max_hash = self.max_hash.clamp(16, MAX_HASH_LIMIT);
        if self.engine_path.as_deref().is_some_and(|p| p.trim().is_empty()) {
            self.engine_path = None;
        }
    }
}

pub fn config_path(dir: PathBuf) -> PathBuf {
    dir.join("config.json")
}
