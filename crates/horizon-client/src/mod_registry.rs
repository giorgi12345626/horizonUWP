//! Horizon's mod registry from inside the game (Options > Mods > Browse mods,
//! docs/design/mod-hotload.md): the same `index.json` the launcher reads (the
//! one its verified registry list pins, `index::record`), the
//! projects this game can install, and installing one exactly as the launcher
//! does (`launcher/src/browser/horizon.rs`, `install_version`): downloaded into
//! `mod-browser/downloads/`, checked against the index (size, SHA-256, the
//! author's signature, the file's own manifest), moved into `horizon-mods/`
//! and recorded in `mod-browser.json`, so the launcher lists, updates and
//! removes it as one of its own.
//!
//! On Xbox UWP (`target_abi = "uwp"`), there is no desktop launcher: the game
//! itself fetches and verifies Horizon's Ed25519-signed `roles-*.json` and
//! `registry.json` (`horizon-release-sign`), verifies the SHA-256 of
//! `index.json`, caches it in `LocalState/mod-browser/v2/`, and lets the
//! player install and uninstall compatible content mods, WebAssembly mods
//! (sandboxed via Pulley64) with their non-native dependencies, and Horizon
//! resource packs — while strictly hiding and refusing all `native-mod`s.
//!
//! Everything here blocks: the game runs it on a worker
//! (`game/interface/mod_browser.rs`).
use crate::mod_browser::Listing;
use horizon_mod_package::index::{self, Index, Kind, Project, Trust, Version};
use std::fs;
use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The Minecraft version this game is: the registry's `game`.
pub const GAME: &str = horizon_core::version::VERSION_ID;
/// The registry's pages on the website, `<SITE>/<id>`.
pub const SITE: &str = "https://playhorizon.dev/mods";
/// What the launcher's browser installed (`installed::MANIFEST`).
pub const MANIFEST: &str = "mod-browser.json";
/// Where a download waits for its checks.
const DOWNLOADS: &str = "mod-browser/downloads";
/// Relative folder where resource packs live inside the game directory.
const RESOURCEPACKS: &str = "resourcepacks";
/// The game asks the registry by this name.
const AGENT: &str = concat!(
    "horizon-rust/horizon/",
    env!("CARGO_PKG_VERSION"),
    " (in-game mod browser)"
);

/// Interleaves IPv4 and IPv6 addresses (Happy Eyeballs style) so broken IPv6
/// routes never stall HTTPS calls on Xbox UWP.
struct InterleavedResolver;

impl ureq::Resolver for InterleavedResolver {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        netloc.to_socket_addrs().map(|iter| {
            let addrs: Vec<SocketAddr> = iter.collect();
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
        })
    }
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(15))
        .redirects(10)
        .resolver(InterleavedResolver)
        .user_agent(AGENT)
        .build()
}

fn call_with_retry(url: &str) -> Result<ureq::Response, ureq::Error> {
    let agent = http_agent();
    let mut attempt = 0u32;
    loop {
        match agent.get(url).set("User-Agent", AGENT).call() {
            Ok(resp) => return Ok(resp),
            Err(ureq::Error::Status(code, resp)) => {
                let retryable = code == 429 || (500..=599).contains(&code);
                if retryable && attempt < 2 {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(500 * u64::from(attempt)));
                    continue;
                }
                return Err(ureq::Error::Status(code, resp));
            }
            Err(ureq::Error::Transport(t)) => {
                if attempt < 2 {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(500 * u64::from(attempt)));
                    continue;
                }
                return Err(ureq::Error::Transport(t));
            }
        }
    }
}

fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(err) => {
            #[cfg(windows)]
            {
                let _ = fs::remove_file(to);
                fs::rename(from, to).map_err(|_| err)
            }
            #[cfg(not(windows))]
            Err(err)
        }
    }
}

/// `HORIZON_MOD_INDEX` (a file or an `https://` address, for a test registry),
/// as the launcher reads it; None for Horizon's registry.
pub fn location() -> Option<String> {
    std::env::var("HORIZON_MOD_INDEX")
        .ok()
        .filter(|v| !v.is_empty())
}

/// A local test registry: its files may be `file://` paths.
fn is_local(at: &str) -> bool {
    !at.starts_with("https://")
}

/// The test registry at `at`, else the verified index for `home`:
/// - On desktop, reads the copy the launcher verified (`index::record`).
/// - On Xbox UWP, autonomously fetches & verifies the Ed25519-signed
///   `roles-*.json` and `registry.json` from `dl.playhorizon.dev` and caches
///   the SHA-256-verified `index.json` in `LocalState/mod-browser/v2/`,
///   falling back to the local verified cache when offline.
pub fn load_index(home: &Path, at: Option<&str>) -> Result<Index, String> {
    match at {
        Some(at) if is_local(at) => Index::parse_local(&fetch_text(at)?),
        Some(at) => Index::parse(&fetch_text(at)?),
        None => {
            #[cfg(target_abi = "uwp")]
            {
                refresh_signed_index(home)
            }
            #[cfg(not(target_abi = "uwp"))]
            {
                Index::parse(&index::record::read(home, None)?)
            }
        }
    }
}

#[cfg(target_abi = "uwp")]
fn fetch_bytes_capped(url: &str, cap: u64) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err(format!("{url} is not an https address"));
    }
    let response = call_with_retry(url).map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("{url}: status {code}"),
        ureq::Error::Transport(t) => format!("{url}: {t}"),
    })?;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(cap.saturating_add(1))
        .read_to_end(&mut body)
        .map_err(|e| format!("{url}: {e}"))?;
    Ok(body)
}

#[cfg(target_abi = "uwp")]
fn refresh_signed_index(home: &Path) -> Result<Index, String> {
    match refresh_signed_index_online(home) {
        Ok(index) => Ok(index),
        Err(online_err) => {
            log::warn!(
                "Horizon UWP: signed mod registry refresh failed ({online_err}); trying local cache"
            );
            match index::record::read(home, None).and_then(|text| Index::parse(&text)) {
                Ok(cached) => {
                    log::info!(
                        "Horizon UWP: using cached verified mod index ({} projects)",
                        cached.projects.len()
                    );
                    Ok(cached)
                }
                Err(_) => Err(online_err),
            }
        }
    }
}

#[cfg(target_abi = "uwp")]
fn refresh_signed_index_online(home: &Path) -> Result<Index, String> {
    use horizon_release_sign::{dist, dist_store};

    let dist_dir = home.join("mod-browser").join("dist");
    let anchor = dist_store::Anchor::built_in();
    let built_in: Vec<String> = horizon_addresses::DIST_BASES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();

    let refreshed = dist_store::refresh(&dist_dir, &anchor, &built_in, |url, cap| {
        fetch_bytes_capped(url, cap as u64)
    })?;
    let list = refreshed.snapshot.list(dist::Kind::Registry)?;
    let registry = refreshed.snapshot.registry()?;
    let pin = index::record::Pin {
        sha256: registry.index.sha256.clone(),
        size: registry.index.size,
    };
    if pin.size > index::record::MAX_INDEX {
        return Err(format!(
            "the signed mod index ({} bytes) exceeds the size limit",
            pin.size
        ));
    }
    let record = index::record::Record {
        epoch: list.epoch,
        seq: list.seq,
        index: pin.clone(),
    };

    // Reuse already-cached index bytes when the verified SHA-256 hasn't changed.
    if let Ok(cached_text) = index::record::read(home, Some(&pin)) {
        if index::record::stored(home).ok().flatten().as_ref() != Some(&record) {
            let _ = index::record::store(home, &record, cached_text.as_bytes());
        }
        return Index::parse(&cached_text);
    }

    let mut bases: Vec<String> = registry.bases.clone();
    for base in &built_in {
        if !bases.contains(base) {
            bases.push(base.clone());
        }
    }
    let mut last_err = String::from("no download base served the verified mod index");
    for base in &bases {
        let url = dist::fill(base, "objects", &pin.sha256);
        let bytes = match fetch_bytes_capped(&url, pin.size) {
            Ok(b) => b,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        if bytes.len() as u64 != pin.size {
            last_err = format!(
                "mod index size mismatch ({} for {})",
                bytes.len(),
                pin.size
            );
            continue;
        }
        let actual_hash = index::sha256(&bytes);
        if !actual_hash.eq_ignore_ascii_case(&pin.sha256) {
            last_err = format!(
                "mod index SHA-256 mismatch ({actual_hash} for {})",
                pin.sha256
            );
            continue;
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| "the mod index is not valid UTF-8".to_owned())?;
        let parsed = Index::parse(&text)?;
        index::record::store(home, &record, text.as_bytes())?;
        log::info!(
            "Horizon UWP: verified signed mod registry (epoch {}, seq {}, {} projects)",
            record.epoch,
            record.seq,
            parsed.projects.len()
        );
        return Ok(parsed);
    }
    Err(last_err)
}

fn fetch_text(at: &str) -> Result<String, String> {
    if !at.starts_with("https://") {
        return fs::read_to_string(at).map_err(|e| format!("{at}: {e}"));
    }
    let response = call_with_retry(at).map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("the mod registry answered {code}"),
        ureq::Error::Transport(t) => format!("the mod registry can't be reached: {t}"),
    })?;
    let mut text = String::new();
    response
        .into_reader()
        .take(index::record::MAX_INDEX)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    Ok(text)
}

#[cfg(target_abi = "uwp")]
fn uwp_version_own_fits(index: &Index, p: &Project, v: &Version) -> bool {
    matches!(p.kind, Kind::Mod | Kind::ResourcePack)
        && v.targets(&p.kind, GAME)
        && v.capabilities.unsupported().is_none()
        && v.wasm_incompatible().is_none()
        && v.side != Some(mod_api::Side::Server)
        && index.revoked(&p.id, &v.file.sha256).is_none()
}

/// The version of project `p` this game installs:
/// - On desktop: the newest content-only mod for this Minecraft version.
/// - On Xbox UWP: the newest compatible `Kind::Mod` (content-only or WASM
///   passing `wasm_incompatible()` and capability checks, with strictly
///   non-native dependencies) or `Kind::ResourcePack`. All `Kind::NativeMod`
///   projects are strictly excluded.
pub fn installable<'a>(index: &Index, p: &'a Project) -> Option<&'a Version> {
    #[cfg(target_abi = "uwp")]
    {
        if !matches!(p.kind, Kind::Mod | Kind::ResourcePack) {
            return None;
        }
        p.versions.iter().find(|v| {
            uwp_version_own_fits(index, p, v)
                && index
                    .missing_dependency_by(p, v, &|q, w| uwp_version_own_fits(index, q, w))
                    .is_none()
        })
    }
    #[cfg(not(target_abi = "uwp"))]
    {
        if p.kind != Kind::Mod {
            return None;
        }
        index
            .installable(p, GAME)
            .filter(|v| v.capabilities.known() == [horizon_mod_package::Capability::Registries])
    }
}

/// The registry's projects the browser offers, most downloaded first, with the
/// version installed in `home` when there is one.
pub fn listings(index: &Index, home: &Path) -> Vec<Listing> {
    let installed = Installed::load(home).unwrap_or_default();
    let mut out: Vec<Listing> = index
        .projects
        .iter()
        .filter_map(|p| {
            let v = installable(index, p)?;
            let is_resourcepack = p.kind == Kind::ResourcePack;
            let is_wasm = p.kind == Kind::Mod && v.wasm.is_some();
            #[cfg(target_abi = "uwp")]
            let badge = if is_resourcepack {
                "[Pack]".to_owned()
            } else if is_wasm {
                "[WASM]".to_owned()
            } else {
                "[Content]".to_owned()
            };
            #[cfg(not(target_abi = "uwp"))]
            let badge = String::new();
            Some(Listing {
                id: p.id.clone(),
                name: p.name.clone(),
                summary: p.summary.clone(),
                description: p.description.clone(),
                authors: p.authors.clone(),
                license: p.license.clone(),
                categories: p.categories.clone(),
                tags: p.tags.clone(),
                version: v.version.clone(),
                published: v.published.clone(),
                changelog: v.changelog.clone(),
                downloads: p.downloads,
                page: format!("{SITE}/{}", p.id),
                installed: installed.version_of(home, &p.id),
                badge,
                is_wasm,
                is_resourcepack,
            })
        })
        .collect();
    out.sort_by(|a, b| b.downloads.cmp(&a.downloads).then(a.name.cmp(&b.name)));
    out
}

/// What [`install`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub id: String,
    pub version: String,
    /// Checked against the author's key, or unsigned (the SHA-256 still pins
    /// the reviewed file).
    pub verified: bool,
    /// True when the installed mod carries a WebAssembly module (`mod.wasm`).
    pub is_wasm: bool,
    /// True when the installed project is a resource pack (in `resourcepacks/`).
    pub is_resourcepack: bool,
    /// True when the game must be restarted for this mod to load (all WASM mods).
    pub needs_restart: bool,
    /// Required dependency mod ids installed/ensured alongside this mod.
    pub installed_deps: Vec<String>,
}

/// What [`uninstall`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    pub id: String,
    pub name: String,
    pub is_wasm: bool,
    pub is_resourcepack: bool,
    pub needs_restart: bool,
}

/// [`install`] by the index verified for `home` as it is now, read again under
/// the folder's install lock. A test registry's `index` is used as given.
/// Also returns the index it went by: None when there is none now.
pub fn install_current(
    index: Arc<Index>,
    home: &Path,
    id: &str,
    get: &dyn Fn(&str, u64) -> Result<Vec<u8>, String>,
) -> (Result<Done, String>, Option<Arc<Index>>) {
    let _lock = match horizon_mod_package::install_lock::lock_home(home) {
        Ok(lock) => lock,
        Err(e) => {
            let e = format!("cannot lock mod browser in {}: {e}", home.display());
            return (Err(e), Some(index));
        }
    };
    let index = match location() {
        Some(_) => index,
        None => {
            #[cfg(target_abi = "uwp")]
            {
                match index::record::read(home, None).and_then(|t| Index::parse(&t)) {
                    Ok(fresh) => Arc::new(fresh),
                    Err(_) => index,
                }
            }
            #[cfg(not(target_abi = "uwp"))]
            {
                match load_index(home, None) {
                    Ok(index) => Arc::new(index),
                    Err(e) => return (Err(e), None),
                }
            }
        }
    };
    (install(&index, home, id, get), Some(index))
}

/// Removes an installed registry mod or resource pack `id` under the folder's
/// install lock.
pub fn uninstall_current(
    index: Option<Arc<Index>>,
    home: &Path,
    id: &str,
) -> (Result<Removed, String>, Option<Arc<Index>>) {
    let _lock = match horizon_mod_package::install_lock::lock_home(home) {
        Ok(lock) => lock,
        Err(e) => {
            let e = format!("cannot lock mod browser in {}: {e}", home.display());
            return (Err(e), index);
        }
    };
    (uninstall(home, id), index)
}

/// Removes `id` from `horizon-mods/` (or `resourcepacks/`) and `mod-browser.json`.
pub fn uninstall(home: &Path, id: &str) -> Result<Removed, String> {
    let _lock = horizon_mod_package::install_lock::lock_home(home)
        .map_err(|e| format!("cannot lock mod browser in {}: {e}", home.display()))?;
    let mut list = Installed::load(home)?;
    let entry = list.position(id).map(|i| list.entries[i].clone());
    let (file, name, kind) = match &entry {
        Some(e) => (
            e["file"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{}/{id}.hmod", crate::mod_list::DIR)),
            e["title"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| id.to_owned()),
            e["kind"].as_str().unwrap_or("mod").to_owned(),
        ),
        None => (
            format!("{}/{id}.hmod", crate::mod_list::DIR),
            id.to_owned(),
            "mod".to_owned(),
        ),
    };
    let path = home.join(&file);
    let is_resourcepack = kind == "resourcepack" || file.starts_with(&format!("{RESOURCEPACKS}/"));
    let mut is_wasm = false;
    if !is_resourcepack && path.exists() {
        if let Ok(package) = horizon_mod_package::Package::read(&path) {
            is_wasm = package.manifest.wasm.is_some();
        }
    }
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    list.remove(id);
    list.save(home)?;
    Ok(Removed {
        id: id.to_owned(),
        name,
        is_wasm,
        is_resourcepack,
        needs_restart: is_wasm,
    })
}

/// Normalize a path lexically without `fs::canonicalize` (which fails with
/// `Access is denied (os error 5)` inside Xbox UWP AppContainer).
fn normalize_lexical(path: &Path) -> Result<PathBuf, String> {
    let abs = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    #[cfg(windows)]
    {
        let s = out.to_string_lossy();
        let clean = if let Some(stripped) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{stripped}")
        } else {
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
        };
        Ok(PathBuf::from(clean))
    }
    #[cfg(not(windows))]
    {
        Ok(out)
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Removes a user `.hmod` file or unpacked mod folder directly inside
/// `<home>/horizon-mods/`, and cleans any matching entry from `mod-browser.json`.
/// Uses plain `std::fs` and `std::path::absolute` (no `fs::canonicalize` or `cap_std`).
pub fn remove_local_mod(
    home: &Path,
    source_path: &Path,
    mod_id: Option<&str>,
) -> Result<(), String> {
    let mods_dir = normalize_lexical(&home.join(crate::mod_list::DIR))?;
    let target = normalize_lexical(source_path)?;
    let Some(parent) = target.parent() else {
        return Err(format!("refusing to delete {}: invalid path", target.display()));
    };
    if !same_dir(parent, &mods_dir) {
        return Err(format!(
            "refusing to delete {} outside {}",
            target.display(),
            mods_dir.display()
        ));
    }
    let Some(file_name_os) = target.file_name() else {
        return Err(format!("refusing to delete {}: invalid name", target.display()));
    };
    let file_name = file_name_os.to_string_lossy();
    if file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name.eq_ignore_ascii_case(horizon_mod_package::manifest::STORAGE_DIR)
    {
        return Err(format!("refusing to delete protected entry {file_name}"));
    }

    let _lock = horizon_mod_package::install_lock::lock_home(home)
        .map_err(|e| format!("cannot lock mod browser in {}: {e}", home.display()))?;

    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.is_dir() => match fs::remove_dir_all(&target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", target.display())),
        },
        Ok(_) => match fs::remove_file(&target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", target.display())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", target.display())),
    }

    if let Ok(mut list) = Installed::load(home) {
        let rel_file = format!("{}/{file_name}", crate::mod_list::DIR);
        let before = list.entries.len();
        let id = mod_id.filter(|id| !id.is_empty());
        list.entries.retain(|e| {
            let same_id = id.is_some_and(|id| e["source"] == "horizon" && e["project"] == id);
            let same_file = e["file"]
                .as_str()
                .is_some_and(|f| f.replace('\\', "/").eq_ignore_ascii_case(&rel_file));
            !(same_id || same_file)
        });
        if list.entries.len() != before {
            list.save(home)?;
        }
    }
    Ok(())
}

#[cfg(target_abi = "uwp")]
fn pick_dependency_version<'a>(
    index: &'a Index,
    req: &index::Requirement,
) -> Result<(&'a Project, &'a Version), String> {
    let dep = index
        .project(&req.id)
        .ok_or_else(|| format!("required dependency '{}' is not in the registry", req.id))?;
    if dep.kind != Kind::Mod {
        return Err(format!(
            "required dependency '{}' is a {} and cannot run on Xbox UWP",
            dep.name,
            dep.kind.name()
        ));
    }
    let chosen = if !req.sha256.is_empty() {
        dep.versions.iter().find(|w| {
            w.version == req.version
                && w.file.sha256.eq_ignore_ascii_case(&req.sha256)
                && uwp_version_own_fits(index, dep, w)
        })
    } else if req.version.is_empty() {
        dep.versions
            .iter()
            .find(|w| uwp_version_own_fits(index, dep, w))
    } else {
        let ver_req = semver::VersionReq::parse(&req.version).map_err(|e| {
            format!(
                "invalid version requirement {:?} for {}: {e}",
                req.version, req.id
            )
        })?;
        dep.versions.iter().find(|w| {
            uwp_version_own_fits(index, dep, w)
                && (ver_req == semver::VersionReq::STAR
                    || horizon_mod_package::dependencies::parse_version(&w.version)
                        .is_ok_and(|ver| ver_req.matches(&ver)))
        })
    };
    let version = chosen.ok_or_else(|| {
        format!(
            "required dependency '{}' ({}) has no Xbox UWP-compatible version",
            dep.name,
            if req.version.is_empty() {
                "any"
            } else {
                &req.version
            }
        )
    })?;
    Ok((dep, version))
}

#[cfg(target_abi = "uwp")]
fn collect_dependencies<'a>(
    index: &'a Index,
    root_p: &'a Project,
    root_v: &'a Version,
) -> Result<Vec<(&'a Project, &'a Version)>, String> {
    let mut order: Vec<(&'a Project, &'a Version)> = Vec::new();
    let mut visiting: Vec<&'a str> = Vec::new();
    let mut visited: std::collections::BTreeSet<&'a str> = std::collections::BTreeSet::new();

    fn walk<'a>(
        index: &'a Index,
        p: &'a Project,
        v: &'a Version,
        visiting: &mut Vec<&'a str>,
        visited: &mut std::collections::BTreeSet<&'a str>,
        order: &mut Vec<(&'a Project, &'a Version)>,
    ) -> Result<(), String> {
        if visited.contains(p.id.as_str()) || visiting.contains(&p.id.as_str()) {
            return Ok(());
        }
        visiting.push(p.id.as_str());
        for req in v.requirements() {
            let (dep, dep_v) = pick_dependency_version(index, req)?;
            walk(index, dep, dep_v, visiting, visited, order)?;
        }
        visiting.pop();
        visited.insert(p.id.as_str());
        order.push((p, v));
        Ok(())
    }

    walk(index, root_p, root_v, &mut visiting, &mut visited, &mut order)?;
    // Drop the root project itself from the dependency list; caller installs it last.
    order.retain(|(p, _)| p.id != root_p.id);
    Ok(order)
}

#[cfg(target_abi = "uwp")]
fn install_resourcepack(
    index: &Index,
    home: &Path,
    p: &Project,
    v: &Version,
    list: &mut Installed,
    get: &dyn Fn(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<Done, String> {
    let relative = format!("{RESOURCEPACKS}/{}.zip", p.id);
    let target = home.join(&relative);
    let ours = list.position(&p.id);
    if let Some(i) = ours
        && list.entries[i]["version"].as_str() == Some(v.version.as_str())
        && target.exists()
    {
        return Ok(Done {
            id: p.id.clone(),
            version: v.version.clone(),
            verified: list.entries[i]["verdict"].as_str() == Some("Verified"),
            is_wasm: false,
            is_resourcepack: true,
            needs_restart: false,
            installed_deps: Vec::new(),
        });
    }
    let bytes = get(&v.file.url, v.file.size)?;
    let staging = home.join(DOWNLOADS);
    fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let download = staging.join(format!("{}.zip.part", p.id));
    fs::write(&download, &bytes).map_err(|e| format!("{}: {e}", download.display()))?;
    let trust = index::check_file(index, p, v, &download).inspect_err(|_| {
        let _ = fs::remove_file(&download);
    })?;
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    replace_file(&download, &target).map_err(|e| format!("{}: {e}", target.display()))?;
    let verified = trust == Trust::Verified;
    list.record(serde_json::json!({
        "source": "horizon",
        "project": p.id,
        "slug": p.id,
        "title": p.name,
        "kind": "resourcepack",
        "version": v.version,
        "number": v.version,
        "file": relative,
        "checksum": format!("SHA-256:{}", v.file.sha256),
        "page": format!("{SITE}/{}", p.id),
        "dependency": false,
        "verdict": if verified { "Verified" } else { "Unsigned" },
    }));
    list.save(home)?;
    Ok(Done {
        id: p.id.clone(),
        version: v.version.clone(),
        verified,
        is_wasm: false,
        is_resourcepack: true,
        needs_restart: false,
        installed_deps: Vec::new(),
    })
}

fn install_single_mod(
    index: &Index,
    home: &Path,
    p: &Project,
    v: &Version,
    dependency: bool,
    list: &mut Installed,
    get: &dyn Fn(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<(bool, bool), String> {
    let id = p.id.as_str();
    let relative = format!("{}/{id}.hmod", crate::mod_list::DIR);
    let target = home.join(&relative);
    let ours = list.position(id);
    let old_file = ours.and_then(|i| list.entries[i]["file"].as_str().map(str::to_owned));
    // A missing file does not relinquish a native pin or change its kind.
    if (ours.is_some() && old_file.as_deref() != Some(relative.as_str()))
        || home
            .join(crate::mod_list::NATIVE_DIR)
            .join(format!("{id}.hmod"))
            .exists()
    {
        return Err("native mods are not supported here".into());
    }
    if target.exists() && old_file.as_deref() == Some(relative.as_str()) {
        let package = horizon_mod_package::Package::read(&target)?;
        if package.manifest.native.is_some() {
            return Err("native mods are not supported here".into());
        }
        #[cfg(not(target_abi = "uwp"))]
        if package.manifest.wasm.is_some() {
            return Err("code mods are installed and updated in the launcher".into());
        }
    }
    if let Some(i) = ours
        && list.entries[i]["version"].as_str() == Some(v.version.as_str())
        && target.exists()
    {
        let is_wasm = horizon_mod_package::Package::read(&target)
            .ok()
            .is_some_and(|pkg| pkg.manifest.wasm.is_some());
        return Ok((
            list.entries[i]["verdict"].as_str() == Some("Verified"),
            is_wasm,
        ));
    }
    // Never overwrite a mod the player put there themselves.
    let theirs = target.exists() && old_file.as_deref() != Some(relative.as_str());
    if theirs || home.join(crate::mod_list::DIR).join(id).is_dir() {
        return Err(format!(
            "a mod with the id {id} is already in {}: move it away first",
            crate::mod_list::DIR
        ));
    }
    if let Some(other) = list.taken_by(&relative, id) {
        return Err(format!("{relative} belongs to {other}: remove it first"));
    }
    let bytes = get(&v.file.url, v.file.size)?;
    let staging = home.join(DOWNLOADS);
    fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let download = staging.join(format!("{id}.hmod.part"));
    fs::write(&download, &bytes).map_err(|e| format!("{}: {e}", download.display()))?;
    let checked = || -> Result<(Trust, bool), String> {
        let trust = index::check_file(index, p, v, &download)?;
        let package = horizon_mod_package::Package::read(&download)?;
        if package.manifest.native.is_some() {
            return Err("native mods cannot be installed on Xbox UWP".into());
        }
        #[cfg(not(target_abi = "uwp"))]
        if package.manifest.wasm.is_some() {
            return Err("code mods are installed and updated in the launcher".into());
        }
        let is_wasm = package.manifest.wasm.is_some();
        Ok((trust, is_wasm))
    };
    let (trust, is_wasm) = checked().inspect_err(|_| {
        let _ = fs::remove_file(&download);
    })?;
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    replace_file(&download, &target).map_err(|e| format!("{}: {e}", target.display()))?;
    let verified = trust == Trust::Verified;
    list.record(serde_json::json!({
        "source": "horizon",
        "project": p.id,
        "slug": p.id,
        "title": p.name,
        "kind": "mod",
        "version": v.version,
        "number": v.version,
        "file": relative,
        "checksum": format!("SHA-256:{}", v.file.sha256),
        "page": format!("{SITE}/{}", p.id),
        "dependency": dependency,
        "verdict": if verified { "Verified" } else { "Unsigned" },
    }));
    Ok((verified, is_wasm))
}

/// Installs the newest installable version of registry project `id` into the
/// game folder `home`: `horizon-mods/<id>.hmod` (or `resourcepacks/<id>.zip`
/// on Xbox UWP), recorded in `mod-browser.json`. Turning it on is the caller's
/// (`horizon-mods.txt` / `options.txt` belong to the game's settings). `get`
/// downloads a file of at most `max` bytes (the network, or a test's files).
pub fn install(
    index: &Index,
    home: &Path,
    id: &str,
    get: &dyn Fn(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<Done, String> {
    let p = index
        .project(id)
        .ok_or_else(|| format!("{id} isn't in Horizon's registry"))?;
    let v = installable(index, p)
        .ok_or_else(|| format!("{} has no version this game can install", p.name))?;
    // Share the entire read/modify/write transaction with other installers.
    let _lock = horizon_mod_package::install_lock::lock_home(home)
        .map_err(|e| format!("cannot lock mod browser in {}: {e}", home.display()))?;
    let mut list = Installed::load(home)?;

    #[cfg(target_abi = "uwp")]
    if p.kind == Kind::ResourcePack {
        return install_resourcepack(index, home, p, v, &mut list, get);
    }

    let mut installed_deps = Vec::new();
    let mut any_wasm = false;

    #[cfg(target_abi = "uwp")]
    {
        let deps = collect_dependencies(index, p, v)?;
        for (dep_p, dep_v) in deps {
            let (_, dep_wasm) =
                install_single_mod(index, home, dep_p, dep_v, true, &mut list, get)?;
            any_wasm |= dep_wasm;
            installed_deps.push(dep_p.id.clone());
        }
    }

    let (verified, is_wasm) = install_single_mod(index, home, p, v, false, &mut list, get)?;
    any_wasm |= is_wasm;
    list.save(home)?;
    Ok(Done {
        id: id.to_owned(),
        version: v.version.clone(),
        verified,
        is_wasm,
        is_resourcepack: false,
        needs_restart: any_wasm,
        installed_deps,
    })
}

/// Downloads `url` (at most `max` bytes): `https://` only, or a `file://` path
/// when the index itself is a local test registry.
pub fn download(url: &str, max: u64) -> Result<Vec<u8>, String> {
    if let Some(path) = url.strip_prefix("file://") {
        if !location().is_some_and(|at| is_local(&at)) {
            return Err(format!("{url} is not an https address"));
        }
        return fs::read(path).map_err(|e| format!("{path}: {e}"));
    }
    if !url.starts_with("https://") {
        return Err(format!("{url} is not an https address"));
    }
    let response = call_with_retry(url).map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(max + 1)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() as u64 > max {
        return Err(format!("{url} is larger than the index says"));
    }
    Ok(body)
}

/// `mod-browser.json`, kept as JSON values so the launcher's entries this
/// game doesn't model (Modrinth resource packs, ported Java mods) are written
/// back as they were.
#[derive(Debug, Default)]
struct Installed {
    entries: Vec<serde_json::Value>,
}

impl Installed {
    fn load(home: &Path) -> Result<Self, String> {
        let path = home.join(MANIFEST);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        let entries = value["entries"]
            .as_array()
            .ok_or_else(|| format!("{}: entries must be an array", path.display()))?
            .clone();
        Ok(Self { entries })
    }

    fn save(&self, home: &Path) -> Result<(), String> {
        let path = home.join(MANIFEST);
        let part = home.join(format!(".{MANIFEST}.part"));
        let text = serde_json::to_string_pretty(&serde_json::json!({ "entries": self.entries }))
            .map_err(|e| e.to_string())?;
        fs::write(&part, text).map_err(|e| format!("{}: {e}", part.display()))?;
        replace_file(&part, &path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The registry's entry for project `id`.
    fn position(&self, id: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e["source"] == "horizon" && e["project"] == id)
    }

    /// The title of another entry that owns `file`.
    fn taken_by(&self, file: &str, id: &str) -> Option<String> {
        self.entries
            .iter()
            .find(|e| e["file"] == file && !(e["source"] == "horizon" && e["project"] == id))
            .map(|e| e["title"].as_str().unwrap_or("another mod").to_owned())
    }

    fn record(&mut self, entry: serde_json::Value) {
        let id = entry["project"].clone();
        self.entries
            .retain(|e| !(e["source"] == "horizon" && e["project"] == id));
        self.entries.push(entry);
    }

    fn remove(&mut self, id: &str) {
        self.entries
            .retain(|e| !(e["source"] == "horizon" && e["project"] == id));
    }

    /// The version of `id` installed from the registry whose file is still
    /// there; for a `horizon-mods/<id>.hmod` put there another way, its
    /// manifest's version.
    fn version_of(&self, home: &Path, id: &str) -> Option<String> {
        if let Some(e) = self.position(id).map(|i| &self.entries[i])
            && let (Some(version), Some(file)) = (e["version"].as_str(), e["file"].as_str())
            && home.join(file).exists()
        {
            return Some(version.to_owned());
        }
        let path: PathBuf = home.join(crate::mod_list::DIR).join(format!("{id}.hmod"));
        horizon_mod_package::Package::read(&path)
            .ok()
            .filter(|p| p.manifest.id == id)
            .map(|p| p.manifest.version)
    }
}

#[cfg(test)]
mod tests;
