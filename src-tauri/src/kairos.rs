//! Kairos from its GitHub releases (FirePlank/5d-chess-engine): the app downloads the build for
//! this computer on first start, checks for newer releases and installs them when asked.
//! Release assets are named `kairos-<os>-<arch>[-avx2][.exe]`, with `SHA256SUMS.txt` beside
//! them; a download is used only when its checksum matches.

use crate::engine::EngineMsg;
use crate::state::{Download, Shared};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const RELEASES: &str = "https://api.github.com/repos/FirePlank/5d-chess-engine/releases/latest";

/// The Kairos build in use.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    /// Release version, without the v ("2.0.0").
    pub version: String,
    pub asset: String,
    /// The binary, relative to the data directory.
    pub file: String,
}

impl Installed {
    pub fn path(&self, data_dir: &Path) -> PathBuf {
        self.file.split('/').fold(data_dir.to_path_buf(), |p, part| p.join(part))
    }
    /// "AVX2", "compatible" or "native".
    pub fn build(&self) -> &'static str {
        if self.asset.contains("-avx2") {
            "AVX2"
        } else if self.asset.contains("-x64") {
            "compatible"
        } else {
            "native"
        }
    }
}

fn record_path(data_dir: &Path) -> PathBuf {
    data_dir.join("kairos").join("installed.json")
}

pub fn load_installed(data_dir: &Path) -> Option<Installed> {
    let i: Installed = serde_json::from_str(&std::fs::read_to_string(record_path(data_dir)).ok()?).ok()?;
    i.path(data_dir).is_file().then_some(i)
}

#[derive(Deserialize, Clone)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Deserialize, Clone)]
pub struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

impl Release {
    pub fn version(&self) -> String {
        self.tag_name.trim_start_matches('v').to_string()
    }
}

/// Whether version `a` is newer than `b` ("2.10.0" > "2.9.1").
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> { v.split(['.', '-']).map(|p| p.parse().unwrap_or(0)).collect() };
    parse(a) > parse(b)
}

/// A failed request in words a user can act on (the details follow for the curious).
fn describe(what: &str, e: &reqwest::Error) -> String {
    if e.is_connect() || e.is_timeout() {
        return format!("Could not reach GitHub to {what}. Check your internet connection.");
    }
    let mut msg = format!("Could not {what}: {e}");
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        msg += &format!(": {s}");
        src = s.source();
    }
    msg
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("5d-chess-lab-engine/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .expect("http client")
}

pub async fn latest() -> Result<Release, String> {
    let r = client()
        .get(RELEASES)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| describe("look for Kairos releases", &e))?;
    if !r.status().is_success() {
        return Err(format!("GitHub answered {} when asked for Kairos releases", r.status()));
    }
    r.json::<Release>().await.map_err(|e| describe("read the Kairos release", &e))
}

/// The asset names that suit this computer, best first.
fn wanted_assets() -> Vec<String> {
    let os = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let exe = std::env::consts::EXE_SUFFIX;
    if cfg!(target_arch = "x86_64") {
        let mut v = Vec::new();
        if cpu_has_v3() {
            v.push(format!("kairos-{os}-x64-avx2{exe}"));
        }
        v.push(format!("kairos-{os}-x64{exe}"));
        v
    } else {
        vec![format!("kairos-{os}-arm64{exe}")]
    }
}

/// Whether this CPU runs x86-64-v3 code (AVX2, BMI2, FMA, ...).
fn cpu_has_v3() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("bmi1")
            && std::arch::is_x86_feature_detected!("bmi2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("lzcnt")
            && std::arch::is_x86_feature_detected!("movbe")
            && std::arch::is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Download and install `release`'s build for this computer, then restart the engine on it.
pub async fn install(shared: &Arc<Shared>, release: &Release) -> Result<(), String> {
    let version = release.version();
    let asset = wanted_assets()
        .iter()
        .find_map(|n| release.assets.iter().find(|a| &a.name == n))
        .cloned()
        .ok_or_else(|| format!("Kairos {version} has no build for this computer"))?;
    let sums = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .ok_or("The release has no checksums")?;
    let http = client();
    let sums = http
        .get(&sums.browser_download_url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| describe("download the checksums", &e))?
        .text()
        .await
        .map_err(|e| describe("download the checksums", &e))?;
    let expected = sums
        .lines()
        .find_map(|l| {
            let mut it = l.split_whitespace();
            let sum = it.next()?;
            let name = it.next()?.trim_start_matches('*');
            (name == asset.name).then(|| sum.to_lowercase())
        })
        .ok_or("The release has no checksum for this build")?;

    let label = format!("Kairos {version}");
    shared.update(true, |s| {
        s.download = Some(Download { label: label.clone(), done: 0, total: asset.size });
        s.update_error = None;
    });
    let resp = http
        .get(&asset.browser_download_url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| describe("download Kairos", &e))?;
    let total = resp.content_length().unwrap_or(asset.size);
    let mut body = Vec::with_capacity(total as usize);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| describe("download Kairos", &e))?;
        body.extend_from_slice(&chunk);
        let done = body.len() as u64;
        shared.update(false, |s| s.download = Some(Download { label: label.clone(), done, total }));
    }
    if hex(&Sha256::digest(&body)) != expected {
        return Err("The download was damaged (checksum mismatch). Try again.".into());
    }

    let dir = shared.data_dir.join("kairos");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file_name = format!("kairos-{version}{}", std::env::consts::EXE_SUFFIX);
    let tmp = dir.join(format!("{file_name}.part"));
    std::fs::write(&tmp, &body).map_err(|e| format!("Could not save the engine: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let path = dir.join(&file_name);
    // The engine may be running from an older file; this one has its own name.
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&tmp, &path).map_err(|e| format!("Could not save the engine: {e}"))?;
    let record = Installed { version: version.clone(), asset: asset.name.clone(), file: format!("kairos/{file_name}") };
    std::fs::write(record_path(&shared.data_dir), serde_json::to_string_pretty(&record).unwrap()).map_err(|e| e.to_string())?;
    let old = shared.installed.lock().unwrap().replace(record);
    shared.update(true, |s| {
        s.download = None;
        s.engine_update = None;
    });
    let _ = shared.engine.send(EngineMsg::Restart);
    // The previous build, once the engine has moved off it.
    if let Some(old) = old
        && old.file != format!("kairos/{file_name}")
    {
        let old_path = old.path(&shared.data_dir);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let _ = std::fs::remove_file(old_path);
        });
    }
    Ok(())
}

/// Check for a newer Kairos: install it when none is installed yet, otherwise offer it.
pub async fn check(shared: &Arc<Shared>) {
    let release = match latest().await {
        Ok(r) => r,
        Err(e) => {
            let missing = shared.installed.lock().unwrap().is_none();
            shared.update(true, |s| {
                s.update_error = Some(e.clone());
                if missing {
                    s.engine_error = Some(e);
                }
            });
            return;
        }
    };
    let current = shared.installed.lock().unwrap().as_ref().map(|i| i.version.clone());
    match current {
        None => {
            if let Err(e) = install(shared, &release).await {
                shared.update(true, |s| {
                    s.download = None;
                    s.update_error = Some(e.clone());
                    s.engine_error = Some(e);
                });
            }
        }
        Some(cur) if newer(&release.version(), &cur) => {
            let v = release.version();
            let known = shared.status.lock().unwrap().engine_update.as_deref() == Some(v.as_str());
            shared.update(true, |s| s.engine_update = Some(v.clone()));
            if !known && shared.config().engine_path.is_none() {
                shared.notify_if_hidden(&format!("Kairos {v} is available"), "Open 5D Chess Lab Engine from the tray to update the engine.");
            }
        }
        Some(_) => shared.update(true, |s| {
            s.engine_update = None;
            s.update_error = None;
        }),
    }
}

/// Install the newest release now (the window's Update button).
pub async fn update(shared: &Arc<Shared>) -> Result<(), String> {
    let release = latest().await?;
    install(shared, &release).await.inspect_err(|e| {
        shared.update(true, |s| {
            s.download = None;
            s.update_error = Some(e.clone());
        })
    })
}
