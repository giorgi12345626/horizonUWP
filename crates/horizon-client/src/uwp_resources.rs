//! Autonomous Minecraft 26.4.1 resource downloader and preparer for Xbox UWP
//! (`target_abi = "uwp"`), combining official Mojang downloads with
//! `horizon_prepare::facts::assemble_with_options` (pure Rust, zero Java).
//!
//! Lookup priority for `horizon-facts-26.4.1.zip`:
//! 1. `LocalState\horizon-facts-26.4.1.zip`
//! 2. `InstalledLocation\Assets\horizon-facts-26.4.1.zip` (bundled in `.appx`)
//! 3. User-supplied HTTP/HTTPS URL (downloaded, validated, saved to `LocalState`).
//!
//! All network calls use `ureq 2.12.1` (`rustls` + `ring` + `webpki-roots`) with
//! `InterleavedResolver` (Happy Eyeballs IPv4/IPv6), bounded 64 KB streaming I/O,
//! SHA-1/SHA-256 verification, atomic `.tmp` -> rename writes, retries, and resume
//! caching in `LocalState\download_cache\` (cleaned automatically after assembly).

use crate::uwp_auth::InterleavedResolver;
use serde_json::Value;
use sha1::{Digest as _, Sha1};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub const MC_VERSION: &str = "26.4.1";
pub const FACTS_FILENAME: &str = "horizon-facts-26.4.1.zip";
pub const FACTS_URL_FILE: &str = "facts_url.txt";
pub const DOWNLOAD_CACHE_DIR: &str = "download_cache";

/// Pinned Mojang metadata from `research-lock.json` for Minecraft 26.4.1.
const MANIFEST_SHA1: &str = "2e78ccd27d8b41f8450ba452a9d47689ee544578";
const MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/v1/packages/2e78ccd27d8b41f8450ba452a9d47689ee544578/26.4.1.json";
const VERSION_MANIFEST_V2_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const CLIENT_SHA1: &str = "c51ee711a01fe08367403248f57ab6be85b372ac";
const ACCEPTED_ASSET_INDEX_SHA1: &[&str] = &["0ce67b61b37acccf33b9851b92095c2b8343f9a9"];
const RESOURCES_BASE_URL: &str = "https://resources.download.minecraft.net";

const DOWNLOAD_WORKERS: usize = 5;
const MAX_RETRIES: usize = 4;
const STREAM_BUF_LEN: usize = 64 * 1024;

/// Where `horizon-facts-26.4.1.zip` is located on this Xbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FactsSource {
    /// Already present in `LocalState\horizon-facts-26.4.1.zip`.
    LocalState(PathBuf),
    /// Bundled inside the `.appx` package at `InstalledLocation\Assets\horizon-facts-26.4.1.zip`.
    BundledAsset(PathBuf),
    /// Not found locally — the setup screen prompts for an HTTP/HTTPS URL.
    NeedsUrl,
}

impl FactsSource {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::LocalState(p) | Self::BundledAsset(p) => Some(p.as_path()),
            Self::NeedsUrl => None,
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::LocalState(_) => format!("LocalState\\{FACTS_FILENAME} (ready)"),
            Self::BundledAsset(_) => "Bundled in app package (ready)".into(),
            Self::NeedsUrl => format!("Not found locally — enter URL to {FACTS_FILENAME}"),
        }
    }
}

/// UWP `LocalState` directory (set at startup by `uwp_bootstrap`).
pub fn local_state_dir() -> PathBuf {
    crate::logging::game_home()
}

/// Checks `LocalState\horizon-facts-26.4.1.zip` first, then
/// `InstalledLocation\Assets\horizon-facts-26.4.1.zip`.
pub fn discover_facts_source() -> FactsSource {
    let local = local_state_dir().join(FACTS_FILENAME);
    if local.is_file() {
        return FactsSource::LocalState(local);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(install_dir) = exe.parent()
    {
        let bundled = install_dir.join("Assets").join(FACTS_FILENAME);
        if bundled.is_file() {
            return FactsSource::BundledAsset(bundled);
        }
    }
    FactsSource::NeedsUrl
}

/// Loads the last entered facts URL from `LocalState\facts_url.txt`, if any.
pub fn load_saved_facts_url() -> String {
    let path = local_state_dir().join(FACTS_URL_FILE);
    let Ok(text) = fs::read_to_string(path) else {
        return String::new();
    };
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .unwrap_or("")
        .to_owned()
}

/// Saves a valid facts URL to `LocalState\facts_url.txt` for retry convenience.
pub fn save_facts_url(url: &str) {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return;
    }
    let dir = local_state_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join(FACTS_URL_FILE);
    let _ = write_bytes_atomic(&path, format!("{trimmed}\n").as_bytes());
}

/// Fast (< 5 ms) startup completeness check for `LocalState\resources\26.4.1`.
/// Returns `None` when resources look complete and ready for Title Screen; returns
/// `Some(reason)` when missing or incomplete so the setup screen opens instead.
pub fn check_incomplete(root: &Path) -> Option<String> {
    let manifest_path = root.join("horizon-resources.json");
    if !manifest_path.is_file() {
        return Some(format!(
            "Missing horizon-resources.json in {}",
            root.display()
        ));
    }
    let bytes = match fs::read(&manifest_path) {
        Ok(b) => b,
        Err(e) => return Some(format!("Cannot read horizon-resources.json: {e}")),
    };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Some("horizon-resources.json is empty".into());
    }
    let manifest: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return Some("horizon-resources.json is not valid JSON".into()),
    };
    if manifest.get("schema").and_then(Value::as_i64) != Some(horizon_prepare::SCHEMA) {
        return Some(format!(
            "Resources schema mismatch (expected {})",
            horizon_prepare::SCHEMA
        ));
    }
    if manifest.get("minecraft").and_then(Value::as_str) != Some(MC_VERSION) {
        return Some(format!(
            "Resources are for Minecraft {:?}, expected {MC_VERSION}",
            manifest.get("minecraft").and_then(Value::as_str)
        ));
    }

    // Check no top-level JSON file was left truncated at 0 bytes.
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension() == Some(std::ffi::OsStr::new("json"))
                && fs::metadata(&path).is_ok_and(|m| m.len() == 0)
            {
                return Some(format!(
                    "{} is empty (interrupted setup)",
                    entry.file_name().to_string_lossy()
                ));
            }
        }
    }

    // Essential computed tables (pure metadata checks, no hashing).
    const REQUIRED_TABLES: &[&str] = &[
        "facts.json",
        "items.json",
        "registries.json",
        "entity-models.json",
        "cached-collision.nbt",
        "occlusion.nbt",
        "movement-properties.nbt",
        "block-behaviours.json",
        "gameplay-facts.json",
        "creative-inventory.json",
        "model-states.json",
        "worldgen/block_flags.json",
    ];
    for rel in REQUIRED_TABLES {
        let p = root.join(rel);
        if !fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Some(format!("Missing required table: {rel}"));
        }
    }

    // Essential Mojang client/index assets (panorama, Unifont, languages, sounds).
    let panorama = root.join("assets/minecraft/textures/gui/title/background/panorama_0.png");
    if !fs::metadata(&panorama).is_ok_and(|m| m.is_file() && m.len() > 100) {
        return Some("Title panorama assets missing or placeholder".into());
    }
    for rel in [
        "assets/minecraft/font/unifont.zip",
        "assets/pack.mcmeta",
        "assets/minecraft/sounds.json",
    ] {
        let p = root.join(rel);
        if !fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Some(format!("Missing required asset: {rel}"));
        }
    }

    None
}

/// Validates a user-entered facts archive URL before starting download.
pub fn validate_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "Enter an http:// or https:// URL to {FACTS_FILENAME}."
        ));
    }
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("URL must start with https:// or http://".into());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL cannot contain spaces or control characters.".into());
    }
    Ok(trimmed.to_owned())
}

/// Live progress snapshot polled by the UI every frame.
#[derive(Clone, Debug, Default)]
pub struct ProgressSnapshot {
    pub stage_label: String,
    pub detail_line: String,
    pub fraction: f32,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub assets_done: usize,
    pub assets_total: usize,
}

/// Terminal outcome from the background download + assembly thread.
#[derive(Clone, Debug)]
pub enum TerminalEvent {
    Completed,
    Cancelled,
    Failed(String),
}

/// Handle to an active background download + `facts::assemble` job.
pub struct SetupWorker {
    progress: Arc<Mutex<ProgressSnapshot>>,
    rx: mpsc::Receiver<TerminalEvent>,
    cancel: Arc<AtomicBool>,
}

impl SetupWorker {
    pub fn start(target_dir: PathBuf, facts_url: Option<String>) -> Self {
        let progress = Arc::new(Mutex::new(ProgressSnapshot {
            stage_label: "Starting setup...".into(),
            detail_line: "Checking local cache and facts archive...".into(),
            fraction: 0.0,
            ..Default::default()
        }));
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));

        let prog_bg = Arc::clone(&progress);
        let cancel_bg = Arc::clone(&cancel);
        let tx_bg = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("uwp-resource-setup".into())
            .spawn(move || {
                let result = run_pipeline(&target_dir, facts_url.as_deref(), &prog_bg, &cancel_bg);
                let event = match result {
                    Ok(()) => TerminalEvent::Completed,
                    Err(PipelineError::Cancelled) => TerminalEvent::Cancelled,
                    Err(PipelineError::Failed(msg)) => TerminalEvent::Failed(msg),
                };
                let _ = tx_bg.send(event);
            });
        if let Err(e) = spawned {
            let _ = tx.send(TerminalEvent::Failed(format!(
                "Could not start setup worker thread: {e}"
            )));
        }

        Self {
            progress,
            rx,
            cancel,
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn try_recv(&self) -> Result<TerminalEvent, mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for SetupWorker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum PipelineError {
    Cancelled,
    Failed(String),
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), PipelineError> {
    if cancel.load(Ordering::Relaxed) {
        Err(PipelineError::Cancelled)
    } else {
        Ok(())
    }
}

fn update_progress(progress: &Mutex<ProgressSnapshot>, f: impl FnOnce(&mut ProgressSnapshot)) {
    let mut guard = progress.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard);
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(45))
        .redirects(10)
        .max_idle_connections_per_host(6)
        .resolver(InterleavedResolver)
        .user_agent(&format!("Horizon-UWP/{}", horizon_core::release::VERSION))
        .build()
}

fn run_pipeline(
    target_dir: &Path,
    facts_url: Option<&str>,
    progress: &Mutex<ProgressSnapshot>,
    cancel: &AtomicBool,
) -> Result<(), PipelineError> {
    let local_state = local_state_dir();
    let cache_dir = local_state.join(DOWNLOAD_CACHE_DIR);
    fs::create_dir_all(&cache_dir).map_err(|e| {
        PipelineError::Failed(format!(
            "Could not create download cache {}: {e}",
            cache_dir.display()
        ))
    })?;

    let agent = http_agent();

    // -------------------------------------------------------------------------
    // Stage 1: Resolve & validate horizon-facts-26.4.1.zip
    // -------------------------------------------------------------------------
    check_cancelled(cancel)?;
    let facts_path = resolve_and_validate_facts(
        &agent,
        &local_state,
        &cache_dir,
        facts_url,
        progress,
        cancel,
    )?;

    // -------------------------------------------------------------------------
    // Stage 2: Fetch Mojang 26.4.1 manifest & asset index
    // -------------------------------------------------------------------------
    check_cancelled(cancel)?;
    update_progress(progress, |p| {
        p.stage_label = "Step 1/4: Fetching Minecraft 26.4.1 manifest...".into();
        p.detail_line = "Contacting piston-meta.mojang.com...".into();
        p.fraction = 0.05;
    });

    let versions_dir = cache_dir.join("versions").join(MC_VERSION);
    fs::create_dir_all(&versions_dir)
        .map_err(|e| PipelineError::Failed(format!("Could not create cache folder: {e}")))?;
    let manifest_path = versions_dir.join(format!("{MC_VERSION}.json"));
    let manifest_bytes =
        fetch_version_manifest(&agent, &manifest_path, cancel).map_err(|e| match e {
            PipelineError::Cancelled => PipelineError::Cancelled,
            PipelineError::Failed(m) => {
                PipelineError::Failed(format!("Failed to download Mojang 26.4.1 manifest: {m}"))
            }
        })?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| PipelineError::Failed(format!("Invalid Mojang version JSON: {e}")))?;

    let client_info = &manifest["downloads"]["client"];
    let client_url = json_str(client_info, "url", "version JSON downloads.client")?;
    let client_sha1 = json_str(client_info, "sha1", "version JSON downloads.client")?;
    if !client_sha1.eq_ignore_ascii_case(CLIENT_SHA1) {
        return Err(PipelineError::Failed(format!(
            "Mojang client.jar SHA-1 mismatch (expected {CLIENT_SHA1}, got {client_sha1})"
        )));
    }
    let client_size = client_info["size"].as_u64().unwrap_or(42_600_000);

    let index_info = &manifest["assetIndex"];
    let index_id = json_str(index_info, "id", "version JSON assetIndex")?;
    let index_url = json_str(index_info, "url", "version JSON assetIndex")?;
    let index_sha1 = json_str(index_info, "sha1", "version JSON assetIndex")?;
    let index_size = index_info["size"].as_u64();
    if !is_safe_segment(&index_id) {
        return Err(PipelineError::Failed(format!(
            "Unsafe assetIndex id: {index_id:?}"
        )));
    }

    let assets_dir = cache_dir.join("assets");
    let index_path = assets_dir.join("indexes").join(format!("{index_id}.json"));
    update_progress(progress, |p| {
        p.stage_label = "Step 1/4: Fetching Minecraft 26.4.1 asset index...".into();
        p.detail_line = format!("Downloading asset index {index_id}.json...");
        p.fraction = 0.07;
    });
    download_file_verified(
        &agent,
        &index_url,
        &index_path,
        Some(&index_sha1),
        index_size,
        None,
        cancel,
    )?;
    if !ACCEPTED_ASSET_INDEX_SHA1
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&index_sha1))
    {
        log::info!(
            "Horizon UWP setup: using republished Mojang asset index {index_id} (sha1 {index_sha1})"
        );
    }

    let index_bytes = fs::read(&index_path)
        .map_err(|e| PipelineError::Failed(format!("Could not read asset index: {e}")))?;
    let index_json: Value = serde_json::from_slice(&index_bytes)
        .map_err(|e| PipelineError::Failed(format!("Invalid asset index JSON: {e}")))?;
    let needed_assets = collect_needed_assets(&index_json)?;
    let assets_total_count = needed_assets.len();
    let assets_total_bytes: u64 = needed_assets.iter().map(|a| a.size).sum();
    let grand_download_bytes = client_size.saturating_add(assets_total_bytes);

    log::info!(
        "Horizon UWP setup: plan = client.jar ({:.1} MB) + {} assets ({:.1} MB)",
        client_size as f64 / 1_048_576.0,
        assets_total_count,
        assets_total_bytes as f64 / 1_048_576.0
    );

    // -------------------------------------------------------------------------
    // Stage 3: Download / verify client.jar (~40.7 MB)
    // -------------------------------------------------------------------------
    check_cancelled(cancel)?;
    let client_jar_path = versions_dir.join(format!("{MC_VERSION}.jar"));
    let downloaded_bytes = Arc::new(AtomicU64::new(0));
    update_progress(progress, |p| {
        p.stage_label = "Step 2/4: Downloading Minecraft 26.4.1 client.jar...".into();
        p.detail_line = format!(
            "0.0 / {:.1} MB (resume supported)",
            client_size as f64 / 1_048_576.0
        );
        p.fraction = 0.08;
        p.bytes_done = 0;
        p.bytes_total = grand_download_bytes;
        p.assets_done = 0;
        p.assets_total = assets_total_count;
    });

    {
        let mut last_ui = Instant::now();
        let mut on_chunk = |file_done: u64, file_total: u64| {
            downloaded_bytes.store(file_done, Ordering::Relaxed);
            if last_ui.elapsed() >= Duration::from_millis(80) || file_done >= file_total {
                last_ui = Instant::now();
                let frac = if client_size > 0 {
                    (file_done as f32 / client_size as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                update_progress(progress, |p| {
                    p.fraction = 0.08 + 0.08 * frac;
                    p.bytes_done = file_done;
                    p.detail_line = format!(
                        "client.jar: {:.1} / {:.1} MB",
                        file_done as f64 / 1_048_576.0,
                        client_size as f64 / 1_048_576.0
                    );
                });
            }
        };
        download_file_verified(
            &agent,
            &client_url,
            &client_jar_path,
            Some(CLIENT_SHA1),
            Some(client_size),
            Some(&mut |done, total| on_chunk(done, total)),
            cancel,
        )
        .map_err(|e| match e {
            PipelineError::Cancelled => PipelineError::Cancelled,
            PipelineError::Failed(m) => {
                PipelineError::Failed(format!("Failed to download client.jar: {m}"))
            }
        })?;
    }
    downloaded_bytes.store(client_size, Ordering::Relaxed);

    // -------------------------------------------------------------------------
    // Stage 4: Download / resume Mojang assets in 5 parallel workers (~462 MB)
    // -------------------------------------------------------------------------
    check_cancelled(cancel)?;
    let objects_dir = assets_dir.join("objects");
    fs::create_dir_all(&objects_dir)
        .map_err(|e| PipelineError::Failed(format!("Could not create assets cache: {e}")))?;

    download_assets_parallel(
        &agent,
        &needed_assets,
        &objects_dir,
        client_size,
        grand_download_bytes,
        progress,
        cancel,
    )?;

    // -------------------------------------------------------------------------
    // Stage 5: Pure-Rust assembly via horizon_prepare::facts::assemble_with_options
    // -------------------------------------------------------------------------
    check_cancelled(cancel)?;
    update_progress(progress, |p| {
        p.stage_label = "Step 4/4: Preparing & assembling 26.4.1 resources...".into();
        p.detail_line = "Running horizon-prepare facts::assemble (no Java)...".into();
        p.fraction = 0.80;
    });

    let sources = horizon_prepare::facts::Sources {
        facts: &facts_path,
        client_jar: &client_jar_path,
        asset_index: &index_path,
        assets_dir: Some(&assets_dir),
    };
    let assemble_log = |line: &str| {
        log::info!("Horizon UWP assemble: {line}");
        update_progress(progress, |p| {
            p.detail_line = line.to_owned();
        });
    };
    let assemble_progress = |frac: f32| {
        let clamped = frac.clamp(0.0, 1.0);
        update_progress(progress, |p| {
            p.fraction = 0.80 + 0.18 * clamped;
        });
    };

    horizon_prepare::facts::assemble_with_options(
        &sources,
        target_dir,
        true,
        true,
        Some(cancel),
        &assemble_log,
        &assemble_progress,
    )
    .map_err(|e| {
        if cancel.load(Ordering::Relaxed) || e == "Cancelled" {
            PipelineError::Cancelled
        } else {
            PipelineError::Failed(format!("Resource assembly failed: {e}"))
        }
    })?;

    if let Some(problem) = check_incomplete(target_dir) {
        return Err(PipelineError::Failed(format!(
            "Assembled resources failed verification: {problem}"
        )));
    }

    // -------------------------------------------------------------------------
    // Cleanup temporary download cache to save ~503 MB on Xbox SSD
    // -------------------------------------------------------------------------
    update_progress(progress, |p| {
        p.stage_label = "Finalizing & cleaning temporary cache...".into();
        p.detail_line = "Removing temporary download cache...".into();
        p.fraction = 0.99;
    });
    if let Err(e) = fs::remove_dir_all(&cache_dir) {
        log::warn!(
            "Horizon UWP setup: could not fully clean {}: {e}",
            cache_dir.display()
        );
    }

    update_progress(progress, |p| {
        p.stage_label = "Minecraft 26.4.1 resources ready!".into();
        p.detail_line = format!("Prepared in {}", target_dir.display());
        p.fraction = 1.0;
    });
    log::info!(
        "Horizon UWP setup: completed successfully into {}",
        target_dir.display()
    );
    Ok(())
}

fn resolve_and_validate_facts(
    agent: &ureq::Agent,
    local_state: &Path,
    cache_dir: &Path,
    facts_url: Option<&str>,
    progress: &Mutex<ProgressSnapshot>,
    cancel: &AtomicBool,
) -> Result<PathBuf, PipelineError> {
    let bundled_path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("Assets").join(FACTS_FILENAME)))
        .filter(|p| p.is_file());

    let local_path = local_state.join(FACTS_FILENAME);
    let mut local_err: Option<String> = None;

    if local_path.is_file() {
        update_progress(progress, |p| {
            p.stage_label = "Validating LocalState facts archive...".into();
            p.detail_line = format!("Checking {}", local_path.display());
            p.fraction = 0.02;
        });
        match horizon_prepare::facts::validate_archive(&local_path) {
            Ok(summary) if summary.minecraft == MC_VERSION => {
                log::info!(
                    "Horizon UWP setup: validated {} ({} tables for MC {})",
                    local_path.display(),
                    summary.table_count,
                    summary.minecraft
                );
                return Ok(local_path);
            }
            Ok(summary) => {
                local_err = Some(format!(
                    "{FACTS_FILENAME} in LocalState is for Minecraft {}, expected {MC_VERSION}",
                    summary.minecraft
                ));
            }
            Err(e) => {
                local_err = Some(format!("Invalid LocalState {FACTS_FILENAME}: {e}"));
            }
        }
    }

    if let Some(bundled) = bundled_path {
        update_progress(progress, |p| {
            p.stage_label = "Validating bundled Horizon 26.4.1 facts archive...".into();
            p.detail_line = format!("Checking {}", bundled.display());
            p.fraction = 0.02;
        });
        match horizon_prepare::facts::validate_archive(&bundled) {
            Ok(summary) if summary.minecraft == MC_VERSION => {
                if let Some(err) = &local_err {
                    log::warn!("Horizon UWP setup: {err}; falling back to bundled facts archive");
                }
                log::info!(
                    "Horizon UWP setup: validated bundled {} ({} tables for MC {})",
                    bundled.display(),
                    summary.table_count,
                    summary.minecraft
                );
                return Ok(bundled);
            }
            Ok(summary) => {
                return Err(PipelineError::Failed(format!(
                    "Bundled {FACTS_FILENAME} is for Minecraft {}, expected {MC_VERSION}",
                    summary.minecraft
                )));
            }
            Err(e) => {
                return Err(PipelineError::Failed(format!(
                    "Bundled {FACTS_FILENAME} is damaged: {e}"
                )));
            }
        }
    }

    let raw_url = facts_url.unwrap_or("").trim();
    if raw_url.is_empty()
        && let Some(err) = local_err
    {
        return Err(PipelineError::Failed(err));
    }
    if local_err.is_some() {
        let _ = fs::remove_file(&local_path);
    }

    let url = validate_url(raw_url).map_err(PipelineError::Failed)?;
    save_facts_url(&url);

    update_progress(progress, |p| {
        p.stage_label = format!("Downloading {FACTS_FILENAME}...");
        p.detail_line = url.clone();
        p.fraction = 0.01;
    });

    let pending_path = cache_dir.join(format!("{FACTS_FILENAME}.pending"));
    let mut last_ui = Instant::now();
    download_file_verified(
        agent,
        &url,
        &pending_path,
        None,
        None,
        Some(&mut |done, total| {
            if last_ui.elapsed() >= Duration::from_millis(80) {
                last_ui = Instant::now();
                let frac = if total > 0 {
                    (done as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                update_progress(progress, |p| {
                    p.fraction = 0.01 + 0.03 * frac;
                    p.detail_line = if total > 0 {
                        format!(
                            "{FACTS_FILENAME}: {:.1} / {:.1} MB",
                            done as f64 / 1_048_576.0,
                            total as f64 / 1_048_576.0
                        )
                    } else {
                        format!("{FACTS_FILENAME}: {:.1} MB downloaded", done as f64 / 1_048_576.0)
                    };
                });
            }
        }),
        cancel,
    )
    .map_err(|e| match e {
        PipelineError::Cancelled => PipelineError::Cancelled,
        PipelineError::Failed(m) => {
            PipelineError::Failed(format!("Could not download {FACTS_FILENAME}: {m}"))
        }
    })?;

    check_cancelled(cancel)?;
    update_progress(progress, |p| {
        p.stage_label = format!("Validating {FACTS_FILENAME}...");
        p.detail_line = "Verifying ZIP integrity and horizon-facts.json checksums...".into();
        p.fraction = 0.04;
    });
    let summary = horizon_prepare::facts::validate_archive(&pending_path).map_err(|e| {
        let _ = fs::remove_file(&pending_path);
        PipelineError::Failed(format!("Downloaded {FACTS_FILENAME} is invalid: {e}"))
    })?;
    if summary.minecraft != MC_VERSION {
        let _ = fs::remove_file(&pending_path);
        return Err(PipelineError::Failed(format!(
            "Downloaded facts archive is for Minecraft {}, expected {MC_VERSION}",
            summary.minecraft
        )));
    }

    let final_path = local_state.join(FACTS_FILENAME);
    rename_atomic(&pending_path, &final_path).map_err(|e| {
        PipelineError::Failed(format!(
            "Could not save validated {FACTS_FILENAME} to LocalState: {e}"
        ))
    })?;
    log::info!(
        "Horizon UWP setup: downloaded and validated {} ({} tables)",
        final_path.display(),
        summary.table_count
    );
    Ok(final_path)
}

fn fetch_version_manifest(
    agent: &ureq::Agent,
    manifest_path: &Path,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, PipelineError> {
    if file_matches_sha1(manifest_path, MANIFEST_SHA1, None)
        && let Ok(bytes) = fs::read(manifest_path)
    {
        return Ok(bytes);
    }

    // Try pinned direct URL first (matches launcher/src/sources.rs).
    if download_file_verified(
        agent,
        MANIFEST_URL,
        manifest_path,
        Some(MANIFEST_SHA1),
        None,
        None,
        cancel,
    )
    .is_ok()
        && let Ok(bytes) = fs::read(manifest_path)
    {
        return Ok(bytes);
    }
    check_cancelled(cancel)?;

    // Fallback: look up 26.4.1 in Mojang's version_manifest_v2.json.
    let v2_bytes = fetch_small_bytes(agent, VERSION_MANIFEST_V2_URL, cancel)?;
    let v2: Value = serde_json::from_slice(&v2_bytes)
        .map_err(|e| PipelineError::Failed(format!("Invalid version_manifest_v2.json: {e}")))?;
    let entry = v2["versions"]
        .as_array()
        .and_then(|arr| arr.iter().find(|v| v["id"].as_str() == Some(MC_VERSION)))
        .ok_or_else(|| {
            PipelineError::Failed(format!(
                "Minecraft {MC_VERSION} not found in Mojang version manifest"
            ))
        })?;
    let url = json_str(entry, "url", "version_manifest_v2 entry")?;
    let sha1 = entry["sha1"].as_str().unwrap_or(MANIFEST_SHA1);
    download_file_verified(agent, &url, manifest_path, Some(sha1), None, None, cancel)?;
    fs::read(manifest_path).map_err(|e| PipelineError::Failed(format!("Read manifest: {e}")))
}

#[derive(Clone, Debug)]
struct AssetObject {
    hash: String,
    size: u64,
}

fn is_horizon_needed_asset(name: &str) -> bool {
    name == "minecraft/sounds.json"
        || name.starts_with("minecraft/sounds/")
        || name == "pack.mcmeta"
        || name.starts_with("minecraft/lang/")
        || name.starts_with("minecraft/font/")
        || name.starts_with("minecraft/resourcepacks/")
        || matches!(
            name,
            "minecraft/textures/gui/title/background/panorama_0.png"
                | "minecraft/textures/gui/title/background/panorama_1.png"
                | "minecraft/textures/gui/title/background/panorama_2.png"
                | "minecraft/textures/gui/title/background/panorama_3.png"
                | "minecraft/textures/gui/title/background/panorama_4.png"
                | "minecraft/textures/gui/title/background/panorama_5.png"
                | "minecraft/textures/gui/title/background/panorama_overlay.png"
        )
}

fn collect_needed_assets(index_json: &Value) -> Result<Vec<AssetObject>, PipelineError> {
    let objects = index_json
        .get("objects")
        .and_then(Value::as_object)
        .ok_or_else(|| PipelineError::Failed("Asset index has no objects map".into()))?;
    let mut seen_hashes = HashSet::with_capacity(objects.len());
    let mut out = Vec::with_capacity(objects.len());
    for (name, info) in objects {
        if !is_horizon_needed_asset(name) {
            continue;
        }
        let hash = json_str(info, "hash", name)?;
        if hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PipelineError::Failed(format!(
                "Invalid asset SHA-1 {hash:?} for {name}"
            )));
        }
        let size = info["size"].as_u64().unwrap_or(0);
        if seen_hashes.insert(hash.clone()) {
            out.push(AssetObject { hash, size });
        }
    }
    Ok(out)
}

fn download_assets_parallel(
    agent: &ureq::Agent,
    assets: &[AssetObject],
    objects_dir: &Path,
    base_bytes: u64,
    grand_total_bytes: u64,
    progress: &Mutex<ProgressSnapshot>,
    cancel: &AtomicBool,
) -> Result<(), PipelineError> {
    let total_count = assets.len();
    if total_count == 0 {
        return Ok(());
    }

    let next_idx = AtomicUsize::new(0);
    let done_count = AtomicUsize::new(0);
    let bytes_done = AtomicU64::new(base_bytes);
    let first_error: Mutex<Option<PipelineError>> = Mutex::new(None);
    let ui_throttle = Mutex::new(Instant::now() - Duration::from_secs(1));

    let report_ui = |force: bool| {
        let mut should = force;
        if !should
            && let Ok(mut last) = ui_throttle.try_lock()
            && last.elapsed() >= Duration::from_millis(80)
        {
            *last = Instant::now();
            should = true;
        }
        if should {
            let files = done_count.load(Ordering::Relaxed);
            let bytes = bytes_done.load(Ordering::Relaxed).min(grand_total_bytes);
            let assets_bytes = bytes.saturating_sub(base_bytes);
            let assets_total_bytes = grand_total_bytes.saturating_sub(base_bytes);
            let frac = if assets_total_bytes > 0 {
                (assets_bytes as f32 / assets_total_bytes as f32).clamp(0.0, 1.0)
            } else {
                files as f32 / total_count as f32
            };
            update_progress(progress, |p| {
                p.stage_label = format!("Step 3/4: Downloading assets ({files} / {total_count})...");
                p.detail_line = format!(
                    "{:.1} / {:.1} MB downloaded (5 parallel workers, resume enabled)",
                    bytes as f64 / 1_048_576.0,
                    grand_total_bytes as f64 / 1_048_576.0
                );
                p.fraction = 0.16 + 0.64 * frac;
                p.bytes_done = bytes;
                p.bytes_total = grand_total_bytes;
                p.assets_done = files;
                p.assets_total = total_count;
            });
        }
    };

    report_ui(true);

    let worker_count = DOWNLOAD_WORKERS.min(total_count);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let mut buf = vec![0u8; STREAM_BUF_LEN];
                loop {
                    if cancel.load(Ordering::Relaxed)
                        || first_error.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                    {
                        break;
                    }
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some(obj) = assets.get(i) else {
                        break;
                    };
                    let prefix = &obj.hash[..2];
                    let dest = objects_dir.join(prefix).join(&obj.hash);
                    let url = format!("{RESOURCES_BASE_URL}/{prefix}/{}", obj.hash);
                    let res = download_object_with_buf(
                        agent,
                        &url,
                        &dest,
                        &obj.hash,
                        obj.size,
                        &mut buf,
                        &bytes_done,
                        cancel,
                        &|| report_ui(false),
                    );
                    match res {
                        Ok(()) => {
                            done_count.fetch_add(1, Ordering::Relaxed);
                            report_ui(false);
                        }
                        Err(err) => {
                            let mut slot = first_error.lock().unwrap_or_else(|e| e.into_inner());
                            if slot.is_none() {
                                *slot = Some(err);
                            }
                            break;
                        }
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return Err(PipelineError::Cancelled);
    }
    if let Some(err) = first_error.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(err);
    }
    report_ui(true);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn download_object_with_buf(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    expected_sha1: &str,
    expected_size: u64,
    buf: &mut [u8],
    global_bytes: &AtomicU64,
    cancel: &AtomicBool,
    on_tick: &dyn Fn(),
) -> Result<(), PipelineError> {
    if file_matches_sha1_with_buf(dest, expected_sha1, Some(expected_size), buf) {
        global_bytes.fetch_add(expected_size, Ordering::Relaxed);
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| PipelineError::Failed(format!("mkdir {}: {e}", parent.display())))?;
    }

    let tmp = tmp_path_for(dest);
    let mut last_err = String::new();
    for attempt in 1..=MAX_RETRIES {
        check_cancelled(cancel)?;
        let mut attempt_added: u64 = 0;
        let attempt_res: Result<(), String> = (|| {
            let resp = agent.get(url).call().map_err(format_ureq_err)?;
            let mut reader = resp.into_reader();
            let mut file =
                fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
            let mut hasher = Sha1::new();
            let mut written: u64 = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let n = reader
                    .read(buf)
                    .map_err(|e| format!("read stream ({expected_sha1}): {e}"))?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n])
                    .map_err(|e| format!("write {}: {e}", tmp.display()))?;
                hasher.update(&buf[..n]);
                let n64 = n as u64;
                written += n64;
                attempt_added += n64;
                global_bytes.fetch_add(n64, Ordering::Relaxed);
                on_tick();
            }
            file.flush()
                .map_err(|e| format!("flush {}: {e}", tmp.display()))?;
            drop(file);

            if expected_size > 0 && written != expected_size {
                return Err(format!(
                    "size mismatch for {expected_sha1}: expected {expected_size}, got {written}"
                ));
            }
            let actual = hex_lower(&hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected_sha1) {
                return Err(format!(
                    "SHA-1 mismatch for {expected_sha1}: got {actual}"
                ));
            }
            rename_atomic(&tmp, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
            Ok(())
        })();

        match attempt_res {
            Ok(()) => return Ok(()),
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                if attempt_added > 0 {
                    global_bytes.fetch_sub(attempt_added, Ordering::Relaxed);
                }
                if cancel.load(Ordering::Relaxed) || err == "Cancelled" {
                    return Err(PipelineError::Cancelled);
                }
                last_err = err;
                if !is_retryable(&last_err) || attempt == MAX_RETRIES {
                    break;
                }
                sleep_cancelable(backoff_for(attempt), cancel)?;
            }
        }
    }
    Err(PipelineError::Failed(format!(
        "Failed downloading asset {expected_sha1} after {MAX_RETRIES} attempts: {last_err}"
    )))
}

fn download_file_verified(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    expected_sha1: Option<&str>,
    expected_size: Option<u64>,
    mut on_progress: Option<&mut dyn FnMut(u64, u64)>,
    cancel: &AtomicBool,
) -> Result<(), PipelineError> {
    if let Some(sha1) = expected_sha1
        && file_matches_sha1(dest, sha1, expected_size)
    {
        let len = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        if let Some(cb) = on_progress.as_deref_mut() {
            cb(len, expected_size.unwrap_or(len));
        }
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| PipelineError::Failed(format!("mkdir {}: {e}", parent.display())))?;
    }

    let tmp = tmp_path_for(dest);
    let mut buf = vec![0u8; STREAM_BUF_LEN];
    let mut last_err = String::new();

    for attempt in 1..=MAX_RETRIES {
        check_cancelled(cancel)?;
        let attempt_res: Result<(), String> = (|| {
            let resp = agent.get(url).call().map_err(format_ureq_err)?;
            let content_len = resp
                .header("Content-Length")
                .and_then(|v| v.parse::<u64>().ok())
                .or(expected_size)
                .unwrap_or(0);
            let mut reader = resp.into_reader();
            let mut file =
                fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
            let mut hasher = Sha1::new();
            let mut written: u64 = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| format!("read stream: {e}"))?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n])
                    .map_err(|e| format!("write {}: {e}", tmp.display()))?;
                if expected_sha1.is_some() {
                    hasher.update(&buf[..n]);
                }
                written += n as u64;
                if let Some(cb) = on_progress.as_deref_mut() {
                    cb(written, content_len);
                }
            }
            file.flush()
                .map_err(|e| format!("flush {}: {e}", tmp.display()))?;
            drop(file);

            if let Some(sz) = expected_size
                && sz > 0
                && written != sz
            {
                return Err(format!("size mismatch: expected {sz} bytes, got {written}"));
            }
            if let Some(sha1) = expected_sha1 {
                let actual = hex_lower(&hasher.finalize());
                if !actual.eq_ignore_ascii_case(sha1) {
                    return Err(format!("SHA-1 mismatch: expected {sha1}, got {actual}"));
                }
            }
            rename_atomic(&tmp, dest).map_err(|e| format!("rename {}: {e}", dest.display()))?;
            Ok(())
        })();

        match attempt_res {
            Ok(()) => return Ok(()),
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                if cancel.load(Ordering::Relaxed) || err == "Cancelled" {
                    return Err(PipelineError::Cancelled);
                }
                last_err = err;
                if !is_retryable(&last_err) || attempt == MAX_RETRIES {
                    break;
                }
                sleep_cancelable(backoff_for(attempt), cancel)?;
            }
        }
    }
    Err(PipelineError::Failed(last_err))
}

fn fetch_small_bytes(
    agent: &ureq::Agent,
    url: &str,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, PipelineError> {
    let mut last_err = String::new();
    for attempt in 1..=MAX_RETRIES {
        check_cancelled(cancel)?;
        let res: Result<Vec<u8>, String> = (|| {
            let resp = agent.get(url).call().map_err(format_ureq_err)?;
            let mut out = Vec::new();
            let mut reader = resp.into_reader().take(16 * 1024 * 1024);
            reader
                .read_to_end(&mut out)
                .map_err(|e| format!("read response: {e}"))?;
            Ok(out)
        })();
        match res {
            Ok(bytes) => return Ok(bytes),
            Err(err) => {
                last_err = err;
                if !is_retryable(&last_err) || attempt == MAX_RETRIES {
                    break;
                }
                sleep_cancelable(backoff_for(attempt), cancel)?;
            }
        }
    }
    Err(PipelineError::Failed(last_err))
}

fn format_ureq_err(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            format!("HTTP {code} {}", resp.status_text())
        }
        ureq::Error::Transport(t) => format!("Network error: {t}"),
    }
}

fn is_retryable(err: &str) -> bool {
    if err.starts_with("HTTP 429") || err.starts_with("HTTP 5") || err.starts_with("HTTP 408") {
        return true;
    }
    if err.starts_with("HTTP 4") {
        return false;
    }
    true
}

fn backoff_for(attempt: usize) -> Duration {
    match attempt {
        1 => Duration::from_millis(500),
        2 => Duration::from_millis(1500),
        3 => Duration::from_millis(3000),
        _ => Duration::from_millis(5000),
    }
}

fn sleep_cancelable(duration: Duration, cancel: &AtomicBool) -> Result<(), PipelineError> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        check_cancelled(cancel)?;
        std::thread::sleep(Duration::from_millis(50));
    }
    check_cancelled(cancel)
}

fn file_matches_sha1(path: &Path, expected_sha1: &str, expected_size: Option<u64>) -> bool {
    let mut buf = vec![0u8; STREAM_BUF_LEN];
    file_matches_sha1_with_buf(path, expected_sha1, expected_size, &mut buf)
}

fn file_matches_sha1_with_buf(
    path: &Path,
    expected_sha1: &str,
    expected_size: Option<u64>,
    buf: &mut [u8],
) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if let Some(sz) = expected_size
        && sz > 0
        && meta.len() != sz
    {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut hasher = Sha1::new();
    loop {
        match file.read(buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    hex_lower(&hasher.finalize()).eq_ignore_ascii_case(expected_sha1)
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn write_bytes_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = tmp_path_for(path);
    fs::write(&tmp, data)?;
    rename_atomic(&tmp, path)
}

fn rename_atomic(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(to);
            fs::rename(from, to)
        }
    }
}

fn json_str(v: &Value, key: &str, ctx: &str) -> Result<String, PipelineError> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| PipelineError::Failed(format!("Missing '{key}' in {ctx}")))
}

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains('/')
        && !s.contains('\\')
        && !s.contains(':')
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
