//! Microsoft account sign-in via OAuth 2.0 Device Code Flow (`microsoft.com/link`)
//! and local account persistence for Xbox UWP (while preserving offline nickname mode).
//!
//! Flow:
//! 1. `POST https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode`
//! 2. Poll `POST https://login.microsoftonline.com/consumers/oauth2/v2.0/token`
//! 3. `POST https://user.auth.xboxlive.com/user/authenticate` (XBL)
//! 4. `POST https://xsts.auth.xboxlive.com/xsts/authorize` (XSTS)
//! 5. `POST https://api.minecraftservices.com/launcher/login` (fallback: `/authentication/login_with_xbox`)
//! 6. `GET  https://api.minecraftservices.com/entitlements/mcstore`
//! 7. `GET  https://api.minecraftservices.com/minecraft/profile`
//!
//! Uses `ureq` with `rustls` + `webpki-roots` (pure Rust/ring TLS, AppContainer safe,
//! zero desktop DLLs or OS certificate store dependency).
//! Tokens and refresh credentials are never logged.

use crate::auth::{self, AuthSession};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CACHE_FILE: &str = "account_cache.json";
pub const CLIENT_ID_FILE: &str = "msa_client_id.txt";

const SCOPE: &str = "XboxLive.signin offline_access";
const MS_BASE: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";
const XBL_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MC_BASE: &str = "https://api.minecraftservices.com";

/// Renew Minecraft access token proactively when less than 1 hour remains.
const RENEW_BEFORE_SECS: u64 = 3600;
/// Consider a cached token immediately usable at startup if > 5 minutes remain.
const MIN_USABLE_SECS: u64 = 300;

/// Selected active account mode stored in `LocalState/account_cache.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountMode {
    Microsoft,
    #[default]
    Offline,
}

/// Cached Microsoft / Minecraft account stored in UWP `LocalState/account_cache.json`.
#[derive(Clone, Serialize, Deserialize)]
pub struct SavedMicrosoftAccount {
    /// Undashed lowercase 32-char UUID.
    pub uuid: String,
    pub name: String,
    #[serde(default)]
    pub xuid: Option<String>,
    pub refresh_token: String,
    pub minecraft_token: String,
    pub minecraft_expires_at: u64,
    #[serde(default = "default_true")]
    pub owns_game: bool,
    #[serde(default)]
    pub skin_url: Option<String>,
    #[serde(default)]
    pub skin_variant: Option<String>,
}

fn default_true() -> bool {
    true
}

impl std::fmt::Debug for SavedMicrosoftAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedMicrosoftAccount")
            .field("uuid", &self.uuid)
            .field("name", &self.name)
            .field("minecraft_expires_at", &self.minecraft_expires_at)
            .field("owns_game", &self.owns_game)
            .field("tokens", &"<hidden>")
            .finish()
    }
}

impl SavedMicrosoftAccount {
    pub fn to_session(&self) -> Option<AuthSession> {
        let uuid = auth::parse_uuid(&self.uuid)?;
        if self.name.is_empty() || self.minecraft_token.is_empty() {
            return None;
        }
        Some(AuthSession::with_xuid(
            &self.name,
            uuid,
            &self.minecraft_token,
            self.xuid.clone(),
        ))
    }

    pub fn usable_at(&self, now: u64) -> bool {
        !self.minecraft_token.is_empty()
            && self.owns_game
            && self.minecraft_expires_at > now + MIN_USABLE_SECS
    }

    pub fn due_refresh_at(&self, now: u64) -> bool {
        self.minecraft_expires_at <= now + RENEW_BEFORE_SECS
    }
}

/// On-disk account cache in `LocalState/account_cache.json`.
/// Switching to Offline preserves `microsoft` so the user can switch back with 1 click.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AccountCache {
    #[serde(default)]
    pub mode: AccountMode,
    #[serde(default)]
    pub microsoft: Option<SavedMicrosoftAccount>,
}

/// Global status of startup/background token renewal so Title/Account UI can display it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BackgroundStatus {
    #[default]
    Idle,
    Refreshing,
    Ready(String),
    NeedsReauth(String),
    Error(String),
}

static BG_STATUS: RwLock<BackgroundStatus> = RwLock::new(BackgroundStatus::Idle);
static SESSION_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn background_status() -> BackgroundStatus {
    BG_STATUS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn set_background_status(status: BackgroundStatus) {
    *BG_STATUS.write().unwrap_or_else(|e| e.into_inner()) = status;
}

/// Incremented whenever the active session changes (sign-in, refresh, offline switch, sign-out).
pub fn session_generation() -> u64 {
    SESSION_GENERATION.load(Ordering::Acquire)
}

fn bump_session_generation() {
    SESSION_GENERATION.fetch_add(1, Ordering::Release);
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Storage directory (`LocalState` on Xbox UWP).
pub fn account_dir() -> PathBuf {
    crate::logging::player_dir()
}

/// Resolve the Azure Application (client) ID from:
/// 1. `<dir>/msa_client_id.txt` (first non-empty, non-`#` line)
/// 2. Runtime environment variable `HORIZON_MSA_CLIENT_ID`
/// 3. Compile-time `HORIZON_MSA_CLIENT_ID`
pub fn client_id(dir: &Path) -> Option<String> {
    if let Ok(text) = std::fs::read_to_string(dir.join(CLIENT_ID_FILE)) {
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                return Some(trimmed.to_owned());
            }
        }
    }
    std::env::var("HORIZON_MSA_CLIENT_ID")
        .ok()
        .or_else(|| option_env!("HORIZON_MSA_CLIENT_ID").map(str::to_owned))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Save a user-supplied Azure App Client ID to `<dir>/msa_client_id.txt`.
pub fn save_client_id(dir: &Path, id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err("Client ID cannot be empty.".into());
    }
    if trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Client ID must contain only letters, digits and hyphens (GUID).".into());
    }
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(CLIENT_ID_FILE);
    write_file_safe(&path, &format!("{trimmed}\n"))
        .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
    Ok(trimmed.to_owned())
}

pub fn load_cache(dir: &Path) -> AccountCache {
    let path = dir.join(CACHE_FILE);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return AccountCache::default();
    };
    match serde_json::from_str::<AccountCache>(&text) {
        Ok(cache) => cache,
        Err(e) => {
            log::warn!("Horizon UWP auth: ignoring unreadable {}: {e}", path.display());
            AccountCache::default()
        }
    }
}

pub fn save_cache(dir: &Path, cache: &AccountCache) -> Result<(), String> {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(CACHE_FILE);
    let json = serde_json::to_string_pretty(cache)
        .map_err(|e| format!("Could not serialize account cache: {e}"))?;
    write_file_safe(&path, &json).map_err(|e| format!("Could not save {}: {e}", path.display()))
}

fn write_file_safe(path: &Path, content: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, content).is_ok() {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(path);
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(path, content)
}

/// Switch immediately to offline mode with `nickname`, preserving any saved Microsoft account.
pub fn activate_offline(dir: &Path, nickname: &str) -> Result<String, String> {
    let saved_name = crate::offline_name::save(dir, nickname)?;
    let mut cache = load_cache(dir);
    cache.mode = AccountMode::Offline;
    let _ = save_cache(dir, &cache);
    auth::clear_current();
    set_background_status(BackgroundStatus::Idle);
    bump_session_generation();
    log::info!("Horizon UWP auth: switched to offline mode ({saved_name})");
    Ok(saved_name)
}

/// Remove saved Microsoft tokens and switch to offline mode.
pub fn sign_out_microsoft(dir: &Path) -> Result<(), String> {
    let mut cache = load_cache(dir);
    cache.microsoft = None;
    cache.mode = AccountMode::Offline;
    save_cache(dir, &cache)?;
    auth::clear_current();
    set_background_status(BackgroundStatus::Idle);
    bump_session_generation();
    log::info!("Horizon UWP auth: signed out of Microsoft account");
    Ok(())
}

/// Install a Microsoft session as active and prepare Minecraft chat keys.
fn apply_microsoft_session(account: &SavedMicrosoftAccount) {
    if let Some(session) = account.to_session() {
        let name = session.name.clone();
        auth::set_current(session);
        auth::prepare_chat_keys(true);
        set_background_status(BackgroundStatus::Ready(name));
        bump_session_generation();
    }
}

/// Called once at startup on Xbox UWP (`Options::read`): restores saved Microsoft session
/// immediately if valid, and spawns a non-blocking refresh thread when renewal is due.
pub fn startup_restore(dir: &Path) {
    let cache = load_cache(dir);
    if cache.mode != AccountMode::Microsoft {
        return;
    }
    let Some(saved) = cache.microsoft else {
        return;
    };
    let now = now_secs();
    let usable = saved.usable_at(now);
    if usable {
        log::info!(
            "Horizon UWP auth: restored cached Microsoft session for {}",
            saved.name
        );
        apply_microsoft_session(&saved);
        if !saved.due_refresh_at(now) {
            return;
        }
    }
    let Some(cid) = client_id(dir) else {
        if !usable {
            set_background_status(BackgroundStatus::NeedsReauth(
                "MSA Client ID is not configured.".into(),
            ));
        }
        return;
    };
    if !usable {
        set_background_status(BackgroundStatus::Refreshing);
    }
    let dir = dir.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("UWP MSA startup refresh".into())
        .spawn(move || {
            log::info!("Horizon UWP auth: refreshing Microsoft token in background");
            match refresh_account(&dir, &cid, &saved) {
                Ok(updated) => {
                    // Only apply if the user has not switched to offline mode in the meantime.
                    let mut current_cache = load_cache(&dir);
                    current_cache.microsoft = Some(updated.clone());
                    let _ = save_cache(&dir, &current_cache);
                    if current_cache.mode == AccountMode::Microsoft {
                        apply_microsoft_session(&updated);
                        log::info!(
                            "Horizon UWP auth: background token refresh succeeded for {}",
                            updated.name
                        );
                    }
                }
                Err(RefreshError::ReauthRequired(msg)) => {
                    log::warn!("Horizon UWP auth: refresh requires re-sign-in: {msg}");
                    if !usable {
                        auth::clear_current();
                        bump_session_generation();
                    }
                    set_background_status(BackgroundStatus::NeedsReauth(msg));
                }
                Err(RefreshError::Transient(msg)) => {
                    log::warn!("Horizon UWP auth: background token refresh failed: {msg}");
                    if !usable {
                        set_background_status(BackgroundStatus::Error(msg));
                    }
                }
            }
        });
}

/// Outcome of trying to switch to an already-saved Microsoft account.
pub enum SwitchMicrosoftOutcome {
    /// Activated immediately from valid cached token (optional silent refresh started).
    ActivatedNow(String),
    /// Token expired: background refresh worker started.
    Refreshing(SignInWorker),
    /// No saved account or missing client ID: start Device Code sign-in.
    NeedsSignIn,
}

/// Switch from Offline to the saved Microsoft account if possible.
pub fn switch_to_saved_microsoft(dir: &Path) -> SwitchMicrosoftOutcome {
    let mut cache = load_cache(dir);
    let Some(saved) = cache.microsoft.clone() else {
        return SwitchMicrosoftOutcome::NeedsSignIn;
    };
    let now = now_secs();
    if saved.usable_at(now) {
        let name = saved.name.clone();
        cache.mode = AccountMode::Microsoft;
        let _ = save_cache(dir, &cache);
        apply_microsoft_session(&saved);
        if saved.due_refresh_at(now)
            && let Some(cid) = client_id(dir)
        {
            let dir = dir.to_path_buf();
            let _ = std::thread::Builder::new()
                .name("UWP MSA silent refresh".into())
                .spawn(move || {
                    if let Ok(updated) = refresh_account(&dir, &cid, &saved) {
                        let mut c = load_cache(&dir);
                        c.microsoft = Some(updated.clone());
                        let _ = save_cache(&dir, &c);
                        if c.mode == AccountMode::Microsoft {
                            apply_microsoft_session(&updated);
                        }
                    }
                });
        }
        return SwitchMicrosoftOutcome::ActivatedNow(name);
    }
    let Some(cid) = client_id(dir) else {
        return SwitchMicrosoftOutcome::NeedsSignIn;
    };
    SwitchMicrosoftOutcome::Refreshing(SignInWorker::start_refresh(dir.to_path_buf(), cid, saved))
}

// ----- Background Worker for Device Code Flow & Explicit Refresh ---------------------------------

#[derive(Clone, Debug)]
pub enum WorkerEvent {
    DeviceCode {
        user_code: String,
        verification_uri: String,
        expires_at: u64,
    },
    Stage(String),
    SignedIn {
        name: String,
        uuid: String,
    },
    Failed(String),
    Cancelled,
}

pub struct SignInWorker {
    rx: mpsc::Receiver<WorkerEvent>,
    cancel: Arc<AtomicBool>,
}

impl SignInWorker {
    pub fn start_device_code(dir: PathBuf, client_id: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_flag = cancel.clone();
        let worker_tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("UWP MSA device code".into())
            .spawn(move || {
                run_device_code_flow(&dir, &client_id, &worker_tx, &cancel_flag);
            });
        if let Err(e) = spawned {
            let _ = tx.send(WorkerEvent::Failed(format!(
                "Could not start sign-in thread: {e}"
            )));
        }
        Self { rx, cancel }
    }

    pub fn start_refresh(
        dir: PathBuf,
        client_id: String,
        saved: SavedMicrosoftAccount,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_flag = cancel.clone();
        let worker_tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("UWP MSA refresh".into())
            .spawn(move || {
                let _ = worker_tx.send(WorkerEvent::Stage("Refreshing Microsoft session...".into()));
                if cancel_flag.load(Ordering::Relaxed) {
                    let _ = worker_tx.send(WorkerEvent::Cancelled);
                    return;
                }
                match refresh_account(&dir, &client_id, &saved) {
                    Ok(updated) => {
                        if cancel_flag.load(Ordering::Relaxed) {
                            let _ = worker_tx.send(WorkerEvent::Cancelled);
                            return;
                        }
                        let mut cache = load_cache(&dir);
                        cache.mode = AccountMode::Microsoft;
                        cache.microsoft = Some(updated.clone());
                        if let Err(e) = save_cache(&dir, &cache) {
                            log::warn!("Horizon UWP auth: {e}");
                        }
                        apply_microsoft_session(&updated);
                        let _ = worker_tx.send(WorkerEvent::SignedIn {
                            name: updated.name,
                            uuid: updated.uuid,
                        });
                    }
                    Err(RefreshError::ReauthRequired(msg)) => {
                        set_background_status(BackgroundStatus::NeedsReauth(msg.clone()));
                        let _ = worker_tx.send(WorkerEvent::Failed(msg));
                    }
                    Err(RefreshError::Transient(msg)) => {
                        set_background_status(BackgroundStatus::Error(msg.clone()));
                        let _ = worker_tx.send(WorkerEvent::Failed(msg));
                    }
                }
            });
        if let Err(e) = spawned {
            let _ = tx.send(WorkerEvent::Failed(format!(
                "Could not start refresh thread: {e}"
            )));
        }
        Self { rx, cancel }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn try_recv(&self) -> Result<WorkerEvent, mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for SignInWorker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn run_device_code_flow(
    dir: &Path,
    client_id: &str,
    tx: &mpsc::Sender<WorkerEvent>,
    cancel: &AtomicBool,
) {
    let _ = tx.send(WorkerEvent::Stage("Contacting Microsoft...".into()));
    let code = match request_device_code(client_id) {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(WorkerEvent::Failed(e));
            return;
        }
    };
    if cancel.load(Ordering::Relaxed) {
        let _ = tx.send(WorkerEvent::Cancelled);
        return;
    }
    let _ = tx.send(WorkerEvent::DeviceCode {
        user_code: code.user_code.clone(),
        verification_uri: code.verification_uri.clone(),
        expires_at: code.expires_at,
    });
    let ms = match poll_device_code(client_id, &code, cancel) {
        Ok(tokens) => tokens,
        Err(PollError::Cancelled) => {
            let _ = tx.send(WorkerEvent::Cancelled);
            return;
        }
        Err(PollError::Failed(msg)) => {
            let _ = tx.send(WorkerEvent::Failed(msg));
            return;
        }
    };
    if cancel.load(Ordering::Relaxed) {
        let _ = tx.send(WorkerEvent::Cancelled);
        return;
    }
    match complete_xbox_and_minecraft(&ms, &|stage| {
        let _ = tx.send(WorkerEvent::Stage(stage.to_owned()));
    }) {
        Ok(account) => {
            if cancel.load(Ordering::Relaxed) {
                let _ = tx.send(WorkerEvent::Cancelled);
                return;
            }
            let mut cache = load_cache(dir);
            cache.mode = AccountMode::Microsoft;
            cache.microsoft = Some(account.clone());
            if let Err(e) = save_cache(dir, &cache) {
                log::warn!("Horizon UWP auth: {e}");
            }
            apply_microsoft_session(&account);
            log::info!("Horizon UWP auth: signed in as {}", account.name);
            let _ = tx.send(WorkerEvent::SignedIn {
                name: account.name,
                uuid: account.uuid,
            });
        }
        Err(msg) => {
            let _ = tx.send(WorkerEvent::Failed(msg));
        }
    }
}

// ----- HTTP / TLS Transport (ureq + rustls + webpki-roots + Happy Eyeballs) ----------------------

fn interleave_addrs(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(first_v6) = addrs.first().map(SocketAddr::is_ipv6) else {
        return addrs;
    };
    let (mut same, mut other): (Vec<_>, Vec<_>) =
        addrs.into_iter().partition(|a| a.is_ipv6() == first_v6);
    same.reverse();
    other.reverse();
    let mut out = Vec::with_capacity(same.len() + other.len());
    while !same.is_empty() || !other.is_empty() {
        out.extend(same.pop());
        out.extend(other.pop());
    }
    out
}

pub(crate) struct InterleavedResolver;

impl ureq::Resolver for InterleavedResolver {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        netloc
            .to_socket_addrs()
            .map(|iter| interleave_addrs(iter.collect()))
    }
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .timeout_connect(Duration::from_secs(10))
        .resolver(InterleavedResolver)
        .user_agent(&format!("Horizon-UWP/{}", horizon_core::release::VERSION))
        .build()
}

fn form_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn form_encode(fields: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(&form_encode_component(k));
        out.push('=');
        out.push_str(&form_encode_component(v));
    }
    out
}

fn post_form(url: &str, fields: &[(&str, &str)], service: &str) -> Result<(u16, Value), String> {
    let body = form_encode(fields);
    let result = http_agent()
        .post(url)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .set("Accept", "application/json")
        .send_string(&body);
    parse_response(result, service)
}

fn post_json(url: &str, body: &Value, service: &str) -> Result<(u16, Value), String> {
    let result = http_agent()
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .send_string(&body.to_string());
    parse_response(result, service)
}

fn get_bearer(url: &str, token: &str, service: &str) -> Result<(u16, Value), String> {
    let result = http_agent()
        .get(url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/json")
        .call();
    parse_response(result, service)
}

fn parse_response(
    result: Result<ureq::Response, ureq::Error>,
    service: &str,
) -> Result<(u16, Value), String> {
    let response = match result {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(ureq::Error::Transport(e)) => {
            let kind = e.kind();
            log::warn!("Horizon UWP auth: transport error contacting {service}: {kind:?}");
            return Err(format!(
                "Could not reach {service} ({kind:?}). Check your internet connection."
            ));
        }
    };
    let status = response.status();
    let text = response.into_string().unwrap_or_default();
    let json = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
    Ok((status, json))
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

// ----- OAuth Device Code & Token Exchange --------------------------------------------------------

struct DeviceCodeResponse {
    user_code: String,
    verification_uri: String,
    interval: u64,
    expires_at: u64,
    device_code: String,
}

struct MsTokens {
    access: String,
    refresh: String,
}

enum PollError {
    Cancelled,
    Failed(String),
}

enum RefreshError {
    ReauthRequired(String),
    Transient(String),
}

fn oauth_error_message(v: &Value) -> String {
    match v.get("error").and_then(Value::as_str) {
        Some("authorization_declined") => "Sign-in was declined in the browser.".into(),
        Some("expired_token") => "The sign-in code expired. Try again.".into(),
        Some("bad_verification_code") => "The sign-in code was not recognised. Try again.".into(),
        Some("invalid_grant") => "Microsoft session expired. Please sign in again.".into(),
        Some("invalid_client" | "unauthorized_client") => {
            "Microsoft rejected the Azure Client ID (check Public Client Flows = Yes).".into()
        }
        Some(code) => format!("Microsoft sign-in failed ({code})."),
        None => "Microsoft sign-in failed.".into(),
    }
}

fn request_device_code(client_id: &str) -> Result<DeviceCodeResponse, String> {
    let (status, v) = post_form(
        &format!("{MS_BASE}/devicecode"),
        &[("client_id", client_id), ("scope", SCOPE)],
        "Microsoft",
    )?;
    match (
        status,
        str_field(&v, "user_code"),
        str_field(&v, "device_code"),
    ) {
        (200, Some(user_code), Some(device_code)) => Ok(DeviceCodeResponse {
            user_code,
            verification_uri: str_field(&v, "verification_uri")
                .unwrap_or_else(|| "https://www.microsoft.com/link".into()),
            interval: v
                .get("interval")
                .and_then(Value::as_u64)
                .unwrap_or(5)
                .clamp(1, 60),
            expires_at: now_secs().saturating_add(
                v.get("expires_in")
                    .and_then(Value::as_u64)
                    .unwrap_or(900)
                    .min(3600),
            ),
            device_code,
        }),
        _ => Err(oauth_error_message(&v)),
    }
}

fn poll_device_code(
    client_id: &str,
    code: &DeviceCodeResponse,
    cancel: &AtomicBool,
) -> Result<MsTokens, PollError> {
    let mut base_interval = code.interval;
    let mut interval = base_interval;
    let mut last_net_err: Option<String> = None;

    loop {
        let deadline = Instant::now() + Duration::from_secs(interval);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return Err(PollError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if now_secs() > code.expires_at {
            return Err(PollError::Failed(
                last_net_err.unwrap_or_else(|| "The sign-in code expired. Try again.".into()),
            ));
        }
        let sent = post_form(
            &format!("{MS_BASE}/token"),
            &[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client_id),
                ("device_code", &code.device_code),
            ],
            "Microsoft",
        );
        let (status, v) = match sent {
            Ok(pair) => pair,
            Err(net_err) => {
                last_net_err = Some(net_err);
                interval = (interval * 2).min(60);
                continue;
            }
        };
        match v.get("error").and_then(Value::as_str) {
            Some("authorization_pending") => {
                last_net_err = None;
                interval = base_interval;
                continue;
            }
            Some("slow_down") => {
                last_net_err = None;
                base_interval = (base_interval + 5).min(60);
                interval = base_interval;
                continue;
            }
            _ if status == 429 || status >= 500 => {
                last_net_err = None;
                interval = (interval * 2).min(60);
                continue;
            }
            _ => {}
        }
        match (
            status,
            str_field(&v, "access_token"),
            str_field(&v, "refresh_token"),
        ) {
            (200, Some(access), Some(refresh)) => {
                return Ok(MsTokens { access, refresh });
            }
            _ => return Err(PollError::Failed(oauth_error_message(&v))),
        }
    }
}

fn refresh_ms_tokens(client_id: &str, refresh_token: &str) -> Result<MsTokens, RefreshError> {
    let (status, v) = post_form(
        &format!("{MS_BASE}/token"),
        &[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("scope", SCOPE),
        ],
        "Microsoft",
    )
    .map_err(RefreshError::Transient)?;

    match (
        status,
        str_field(&v, "access_token"),
        str_field(&v, "refresh_token"),
    ) {
        (200, Some(access), Some(refresh)) => Ok(MsTokens { access, refresh }),
        (200, Some(access), None) => Ok(MsTokens {
            access,
            refresh: refresh_token.to_owned(),
        }),
        _ => {
            let err_code = v.get("error").and_then(Value::as_str);
            let msg = oauth_error_message(&v);
            if matches!(
                err_code,
                Some("invalid_grant" | "invalid_client" | "unauthorized_client")
            ) {
                Err(RefreshError::ReauthRequired(msg))
            } else {
                Err(RefreshError::Transient(msg))
            }
        }
    }
}

fn refresh_account(
    dir: &Path,
    client_id: &str,
    saved: &SavedMicrosoftAccount,
) -> Result<SavedMicrosoftAccount, RefreshError> {
    let ms = refresh_ms_tokens(client_id, &saved.refresh_token)?;
    // Persist rotated refresh token right away so a later transient Xbox/MC error
    // cannot strand the account with a revoked old refresh token.
    if ms.refresh != saved.refresh_token {
        let mut cache = load_cache(dir);
        if let Some(ref mut acc) = cache.microsoft
            && acc.uuid == saved.uuid
        {
            acc.refresh_token = ms.refresh.clone();
            let _ = save_cache(dir, &cache);
        }
    }
    complete_xbox_and_minecraft(&ms, &|_| {}).map_err(RefreshError::Transient)
}

fn xsts_error_message(code: u64) -> String {
    match code {
        2148916233 => "This Microsoft account has no Xbox profile yet. Sign in once at xbox.com to create one.".into(),
        2148916235 => "Xbox Live is not available in your country or region.".into(),
        2148916236 | 2148916237 => "This account needs adult verification on xbox.com.".into(),
        2148916238 => "Child account: an adult must add this account to a Microsoft family.".into(),
        _ => format!("Xbox Live refused the sign-in (XErr {code})."),
    }
}

fn complete_xbox_and_minecraft(
    ms: &MsTokens,
    on_stage: &dyn Fn(&str),
) -> Result<SavedMicrosoftAccount, String> {
    // 1. Xbox Live (XBL)
    on_stage("Signing in to Xbox Live...");
    let (status, xbl) = post_json(
        XBL_URL,
        &json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={}", ms.access),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        }),
        "Xbox Live",
    )?;
    let xbl_token = str_field(&xbl, "Token")
        .filter(|_| status == 200)
        .ok_or("Xbox Live refused the sign-in.")?;

    // 2. XSTS
    on_stage("Authorizing Xbox Live (XSTS)...");
    let (status, xsts) = post_json(
        XSTS_URL,
        &json!({
            "Properties": {
                "SandboxId": "RETAIL",
                "UserTokens": [xbl_token],
            },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT",
        }),
        "Xbox Live XSTS",
    )?;
    if let Some(code) = xsts.get("XErr").and_then(Value::as_u64) {
        log::warn!("Horizon UWP auth: XSTS refused sign-in (XErr={code})");
        return Err(xsts_error_message(code));
    }
    let claims = xsts.pointer("/DisplayClaims/xui/0");
    let (Some(xsts_token), Some(uhs)) = (
        str_field(&xsts, "Token").filter(|_| status == 200),
        claims.and_then(|c| str_field(c, "uhs")),
    ) else {
        return Err("Xbox Live XSTS refused the sign-in.".into());
    };
    let xuid = claims.and_then(|c| str_field(c, "xid"));

    // 3. Minecraft Services login (`launcher/login` first, fallback to `login_with_xbox`)
    on_stage("Logging in to Minecraft Services...");
    let xtoken = format!("XBL3.0 x={uhs};{xsts_token}");
    let (mc_token, expires_in) = minecraft_login_token(&xtoken)?;
    let expires_at = now_secs().saturating_add(expires_in.min(7 * 86_400));

    // 4. Entitlements check (Minecraft Java Edition / Game Pass)
    on_stage("Checking Minecraft Java ownership...");
    let owns_game = check_entitlements(&mc_token)?;
    if !owns_game {
        return Err("This Microsoft account does not own Minecraft: Java Edition.".into());
    }

    // 5. Minecraft profile (UUID, name, skin)
    on_stage("Loading Minecraft profile...");
    let (uuid, name, skin_url, skin_variant) = fetch_minecraft_profile(&mc_token)?;

    Ok(SavedMicrosoftAccount {
        uuid,
        name,
        xuid,
        refresh_token: ms.refresh.clone(),
        minecraft_token: mc_token,
        minecraft_expires_at: expires_at,
        owns_game: true,
        skin_url,
        skin_variant,
    })
}

fn minecraft_login_token(xtoken: &str) -> Result<(String, u64), String> {
    let lifetime = |v: &Value| v.get("expires_in").and_then(Value::as_u64).unwrap_or(86400);

    // Try `/launcher/login` first so brand-new accounts get a profile-bound token.
    if let Ok((200, v)) = post_json(
        &format!("{MC_BASE}/launcher/login"),
        &json!({ "xtoken": xtoken, "platform": "PC_LAUNCHER" }),
        "Minecraft Services",
    ) && let Some(token) = str_field(&v, "access_token")
    {
        return Ok((token, lifetime(&v)));
    }

    let (status, v) = post_json(
        &format!("{MC_BASE}/authentication/login_with_xbox"),
        &json!({ "identityToken": xtoken }),
        "Minecraft Services",
    )?;
    match (status, str_field(&v, "access_token")) {
        (200, Some(token)) => Ok((token, lifetime(&v))),
        (403, _) => Err(
            "Minecraft Services returned 403: this Azure Client ID is not approved by Mojang yet (aka.ms/mce-reviewappid)."
                .into(),
        ),
        (429, _) => Err("Too many sign-in attempts. Wait a minute and try again.".into()),
        _ => Err(format!(
            "Minecraft Services refused the sign-in (HTTP {status})."
        )),
    }
}

fn check_entitlements(mc_token: &str) -> Result<bool, String> {
    let (status, v) = get_bearer(
        &format!("{MC_BASE}/entitlements/mcstore"),
        mc_token,
        "Minecraft Services",
    )?;
    if status != 200 {
        return Err(format!(
            "Could not verify Minecraft ownership (HTTP {status})."
        ));
    }
    Ok(v.get("items")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                matches!(
                    item.get("name").and_then(Value::as_str),
                    Some("game_minecraft" | "product_minecraft")
                )
            })
        }))
}

fn fetch_minecraft_profile(
    mc_token: &str,
) -> Result<(String, String, Option<String>, Option<String>), String> {
    let (status, v) = get_bearer(
        &format!("{MC_BASE}/minecraft/profile"),
        mc_token,
        "Minecraft Services",
    )?;
    if status == 404 {
        return Err(
            "No Minecraft Java profile found. Create your profile at minecraft.net first.".into(),
        );
    }
    if status != 200 {
        return Err(format!(
            "Could not load Minecraft profile (HTTP {status})."
        ));
    }
    let (Some(uuid), Some(name)) = (str_field(&v, "id"), str_field(&v, "name")) else {
        return Err("Minecraft profile response was missing id or name.".into());
    };
    let active_skin = v
        .get("skins")
        .and_then(Value::as_array)
        .and_then(|list| {
            list.iter()
                .find(|s| s.get("state").and_then(Value::as_str) == Some("ACTIVE"))
        });
    let skin_url = active_skin.and_then(|s| str_field(s, "url"));
    let skin_variant = active_skin.and_then(|s| {
        str_field(s, "variant").map(|var| var.to_lowercase())
    });
    Ok((uuid.replace('-', "").to_lowercase(), name, skin_url, skin_variant))
}
