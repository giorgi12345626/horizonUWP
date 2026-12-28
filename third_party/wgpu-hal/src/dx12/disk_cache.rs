//! Horizon: compiled DX12 shaders (pre-naga & HLSL -> DXBC/DXIL) and native driver PSO blobs
//! (`D3D12_CACHED_PIPELINE_STATE`) kept on disk between runs.
//!
//! Two persistent cache files are supported:
//! - `dx12-shaders.bin` (`set_file`): caches compiled DXBC/DXIL bytecode under both pre-naga
//!   keys (skipping `naga::back::hlsl::Writer::write` entirely on warm launches) and legacy
//!   HLSL-source keys.
//! - `dx12-pso.bin` (`set_pso_file`): caches native `ID3D12PipelineState::GetCachedBlob()`
//!   driver blobs keyed by adapter/driver identity, serialized root signature hash, shader
//!   bytecodes, and full pipeline state descriptor.
//!
//! Writes are buffered in memory during pipeline construction and persisted atomically in a
//! single batch via `std::fs::write` + `std::fs::rename` (no `sync_all()`, no `cap_std`),
//! safe for UWP AppContainer.
//!
//! File format: 8-byte `MAGIC`, then records of `key: u128 LE`, `len: u32 LE`,
//! `check: u64 LE` (FNV-1a 64 of the bytes), `bytes`.

use alloc::{sync::Arc, vec::Vec};
use core::fmt;
use std::{
    fs,
    io::{self, Seek as _, SeekFrom, Write as _},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};

use hashbrown::HashMap;

const MAGIC: &[u8; 8] = b"HZDXSC1\n";
#[cfg(not(target_abi = "uwp"))]
const PSO_MAGIC: &[u8; 8] = b"HZDXPS1\n";
const HEADER: usize = 16 + 4 + 8;

/// Past this the shader cache file is compacted/reset: Horizon's shaders take a few MiB.
pub const MAX_BYTES: u64 = 64 << 20;
/// Past this the PSO cache file is reset: ~100 DX12 PSO blobs typically take ~5-25 MiB.
pub const MAX_PSO_BYTES: u64 = 128 << 20;

static FILE: OnceLock<PathBuf> = OnceLock::new();
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

#[cfg(not(target_abi = "uwp"))]
static PSO_FILE: OnceLock<PathBuf> = OnceLock::new();
#[cfg(not(target_abi = "uwp"))]
static PSO_CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

static SHADER_PRE_HITS: AtomicU64 = AtomicU64::new(0);
static SHADER_HLSL_HITS: AtomicU64 = AtomicU64::new(0);
static SHADER_MISSES: AtomicU64 = AtomicU64::new(0);
#[cfg(not(target_abi = "uwp"))]
static PSO_HITS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(target_abi = "uwp"))]
static PSO_MISSES: AtomicU64 = AtomicU64::new(0);
#[cfg(not(target_abi = "uwp"))]
static PSO_REJECTED: AtomicU64 = AtomicU64::new(0);

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Keep compiled DX12 shaders in `path` for the rest of the run. Only the first
/// call counts; without one nothing is kept on disk.
pub fn set_file(path: PathBuf) {
    let _ = FILE.set(path);
}

/// Keep native DX12 PSO blobs (`GetCachedBlob`) in `path` for the rest of the run.
/// Only the first call counts; without one no PSO blobs are kept on disk.
/// No-op on UWP where `ID3D12PipelineState::GetCachedBlob()` triggers `DXGI_ERROR_DEVICE_REMOVED`.
pub fn set_pso_file(path: PathBuf) {
    #[cfg(target_abi = "uwp")]
    let _ = path;
    #[cfg(not(target_abi = "uwp"))]
    let _ = PSO_FILE.set(path);
}

pub(super) fn shader_cache_enabled() -> bool {
    FILE.get().is_some()
}

#[cfg(not(target_abi = "uwp"))]
pub(super) fn pso_cache_enabled() -> bool {
    PSO_FILE.get().is_some()
}

pub(super) struct Cache {
    path: PathBuf,
    magic: &'static [u8; 8],
    max_bytes: u64,
    entries: HashMap<u128, Arc<[u8]>>,
    /// Where the next append record goes (used by legacy `append` and size tracking).
    end: u64,
    dirty: bool,
}

fn cache() -> Option<&'static Mutex<Cache>> {
    let path = FILE.get()?;
    Some(CACHE.get_or_init(|| Mutex::new(Cache::load_with(path.clone(), MAGIC, MAX_BYTES))))
}

#[cfg(not(target_abi = "uwp"))]
fn pso_cache() -> Option<&'static Mutex<Cache>> {
    let path = PSO_FILE.get()?;
    Some(
        PSO_CACHE
            .get_or_init(|| Mutex::new(Cache::load_with(path.clone(), PSO_MAGIC, MAX_PSO_BYTES))),
    )
}

/// Pre-naga DXBC lookup (called before `naga::back::hlsl::Writer::write`).
pub(super) fn get_pre_naga(key: u128) -> Option<Arc<[u8]>> {
    let cache = cache()?.lock().ok()?;
    let found = cache.entries.get(&key).cloned();
    if found.is_some() {
        SHADER_PRE_HITS.fetch_add(1, Ordering::Relaxed);
    }
    found
}

/// Record compiled DXBC under its pre-naga key (buffered in memory until flush).
pub(super) fn put_pre_naga(key: u128, bytes: Arc<[u8]>) {
    let Some(cache) = cache() else { return };
    let Ok(mut cache) = cache.lock() else { return };
    cache.insert_buffered(key, bytes);
}

/// The bytecode compiled for an HLSL `key` in an earlier run.
pub(super) fn get(key: u128) -> Option<Arc<[u8]>> {
    let cache = cache()?.lock().ok()?;
    let found = cache.entries.get(&key).cloned();
    if found.is_some() {
        SHADER_HLSL_HITS.fetch_add(1, Ordering::Relaxed);
    } else {
        SHADER_MISSES.fetch_add(1, Ordering::Relaxed);
    }
    found
}

/// Keep `bytes` for HLSL `key` (buffered in memory until flush).
pub(super) fn put(key: u128, bytes: Arc<[u8]>) {
    let Some(cache) = cache() else { return };
    let Ok(mut cache) = cache.lock() else { return };
    cache.insert_buffered(key, bytes);
}

/// Look up a cached native DX12 PSO blob.
#[cfg(not(target_abi = "uwp"))]
pub(super) fn get_pso(key: u128) -> Option<Arc<[u8]>> {
    let cache = pso_cache()?.lock().ok()?;
    let found = cache.entries.get(&key).cloned();
    if found.is_some() {
        PSO_HITS.fetch_add(1, Ordering::Relaxed);
    } else {
        PSO_MISSES.fetch_add(1, Ordering::Relaxed);
    }
    found
}

/// Buffer a freshly extracted `GetCachedBlob()` PSO blob in memory until flush.
#[cfg(not(target_abi = "uwp"))]
pub(super) fn put_pso(key: u128, bytes: &[u8]) {
    let Some(cache) = pso_cache() else { return };
    let Ok(mut cache) = cache.lock() else { return };
    cache.insert_buffered(key, Arc::from(bytes));
}

/// Drop a cached PSO blob that the DX12 driver rejected (e.g. after a driver/OS update).
#[cfg(not(target_abi = "uwp"))]
pub(super) fn invalidate_pso(key: u128) {
    PSO_REJECTED.fetch_add(1, Ordering::Relaxed);
    let Some(cache) = pso_cache() else { return };
    let Ok(mut cache) = cache.lock() else { return };
    if cache.entries.remove(&key).is_some() {
        cache.dirty = true;
    }
}

/// Flush dirty shader/PSO caches atomically to disk and emit one summary log line if any
/// lookups happened since the previous flush.
pub fn flush_and_log() {
    flush_quiet();
    let pre_hits = SHADER_PRE_HITS.swap(0, Ordering::Relaxed);
    let hlsl_hits = SHADER_HLSL_HITS.swap(0, Ordering::Relaxed);
    let shader_misses = SHADER_MISSES.swap(0, Ordering::Relaxed);
    #[cfg(target_abi = "uwp")]
    if pre_hits + hlsl_hits + shader_misses > 0 {
        log::info!(
            "Horizon DX12 cache: shaders {pre_hits} pre-naga hit / {hlsl_hits} hlsl hit / \
             {shader_misses} miss (PSO cache disabled on UWP)"
        );
    }
    #[cfg(not(target_abi = "uwp"))]
    {
        let pso_hits = PSO_HITS.swap(0, Ordering::Relaxed);
        let pso_misses = PSO_MISSES.swap(0, Ordering::Relaxed);
        let pso_rejected = PSO_REJECTED.swap(0, Ordering::Relaxed);
        if pre_hits + hlsl_hits + shader_misses + pso_hits + pso_misses + pso_rejected > 0 {
            log::info!(
                "Horizon DX12 cache: shaders {pre_hits} pre-naga hit / {hlsl_hits} hlsl hit / \
                 {shader_misses} miss; PSO {pso_hits} hit / {pso_misses} miss ({pso_rejected} driver-rejected)"
            );
        }
    }
}

/// Flush any dirty shader/PSO caches to disk without logging summary statistics.
pub fn flush_quiet() {
    if let Some(cache) = CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            if let Err(error) = guard.flush() {
                log::warn!("DX12 shader cache {}: {error}", guard.path.display());
            }
        }
    }
    #[cfg(not(target_abi = "uwp"))]
    if let Some(cache) = PSO_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            if let Err(error) = guard.flush() {
                log::warn!("DX12 PSO cache {}: {error}", guard.path.display());
            }
        }
    }
}

/// The key of one HLSL compile.
pub(super) fn key(
    compiler: &str,
    shader_model: &str,
    stage: &str,
    entry: &str,
    source: &str,
) -> u128 {
    let mut hash = Fnv128::new();
    for part in [compiler, shader_model, stage, entry, source] {
        hash.write(&(part.len() as u64).to_le_bytes());
        hash.write(part.as_bytes());
    }
    hash.0
}

/// Deterministic 128-bit hash of raw bytes (e.g. a serialized D3D12 root signature blob).
pub(super) fn hash_bytes(bytes: &[u8]) -> u128 {
    let mut hash = Hasher128::new();
    hash.update_bytes(bytes);
    hash.finish_128()
}

/// Deterministic 128-bit hash of a validated Naga IR module, streamed without allocating.
pub(super) fn hash_naga_module(module: &naga::Module) -> u128 {
    use core::fmt::Write as _;
    let mut hash = Hasher128::new();
    hash.update_str("hz-naga-ir-v1");
    let _ = write!(&mut hash, "{module:?}");
    hash.finish_128()
}

/// Streaming 128-bit FNV-1a hasher implementing both `core::hash::Hasher` and `core::fmt::Write`.
pub(super) struct Hasher128(Fnv128);

impl Hasher128 {
    pub(super) fn new() -> Self {
        Self(Fnv128::new())
    }

    pub(super) fn update_bytes(&mut self, bytes: &[u8]) {
        self.0.write(&(bytes.len() as u64).to_le_bytes());
        self.0.write(bytes);
    }

    pub(super) fn update_str(&mut self, s: &str) {
        self.update_bytes(s.as_bytes());
    }

    pub(super) fn update_bool(&mut self, value: bool) {
        self.0.write(&[u8::from(value)]);
    }

    pub(super) fn update_u8(&mut self, value: u8) {
        self.0.write(&[value]);
    }

    #[cfg(not(target_abi = "uwp"))]
    pub(super) fn update_i32(&mut self, value: i32) {
        self.0.write(&value.to_le_bytes());
    }

    pub(super) fn update_u32(&mut self, value: u32) {
        self.0.write(&value.to_le_bytes());
    }

    pub(super) fn update_u64(&mut self, value: u64) {
        self.0.write(&value.to_le_bytes());
    }

    pub(super) fn update_u128(&mut self, value: u128) {
        self.0.write(&value.to_le_bytes());
    }

    #[cfg(not(target_abi = "uwp"))]
    pub(super) fn update_f32(&mut self, value: f32) {
        self.0.write(&value.to_bits().to_le_bytes());
    }

    pub(super) fn finish_128(self) -> u128 {
        self.0 .0
    }
}

impl core::hash::Hasher for Hasher128 {
    fn finish(&self) -> u64 {
        self.0 .0 as u64
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.write(bytes);
    }
}

impl fmt::Write for Hasher128 {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

impl Cache {
    #[cfg_attr(not(test), allow(dead_code))]
    fn load(path: PathBuf) -> Self {
        Self::load_with(path, MAGIC, MAX_BYTES)
    }

    fn load_with(path: PathBuf, magic: &'static [u8; 8], max_bytes: u64) -> Self {
        let bytes = match fs::metadata(&path) {
            Ok(meta) if meta.len() <= max_bytes => fs::read(&path).unwrap_or_default(),
            _ => Vec::new(),
        };
        let (entries, end) = parse(&bytes, magic);
        Self {
            path,
            magic,
            max_bytes,
            entries,
            end,
            dirty: false,
        }
    }

    fn insert_buffered(&mut self, key: u128, bytes: Arc<[u8]>) {
        if self.entries.contains_key(&key) {
            return;
        }
        let Ok(record_bytes) = u64::try_from(HEADER + bytes.len()) else {
            return;
        };
        if self.end.saturating_add(record_bytes) > self.max_bytes {
            self.entries.clear();
            self.end = self.magic.len() as u64;
        }
        self.end = self.end.saturating_add(record_bytes);
        self.entries.insert(key, bytes);
        self.dirty = true;
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let estimated: usize = self.magic.len()
            + self
                .entries
                .values()
                .map(|b| HEADER + b.len())
                .sum::<usize>();
        let mut buf = Vec::with_capacity(estimated);
        buf.extend_from_slice(self.magic);
        for (&key, bytes) in &self.entries {
            let Ok(len) = u32::try_from(bytes.len()) else {
                continue;
            };
            if (buf.len() + HEADER + bytes.len()) as u64 > self.max_bytes {
                break;
            }
            buf.extend_from_slice(&key.to_le_bytes());
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(&fnv64(bytes).to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("dx12-cache.bin");
        let temp_name = format!(
            ".{file_name}.{}-{}.tmp",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed),
        );
        let temp = self.path.with_file_name(temp_name);
        if let Err(err) = fs::write(&temp, &buf) {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
        if let Err(err) = fs::rename(&temp, &self.path) {
            let retry = if matches!(
                err.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
            ) {
                let _ = fs::remove_file(&self.path);
                fs::rename(&temp, &self.path)
            } else {
                Err(err)
            };
            if let Err(err) = retry {
                let _ = fs::remove_file(&temp);
                return Err(err);
            }
        }
        self.end = buf.len() as u64;
        self.dirty = false;
        Ok(())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn append(&mut self, key: u128, bytes: &[u8]) -> io::Result<()> {
        if self.entries.contains_key(&key) {
            return Ok(());
        }
        let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        if self.end + (HEADER + bytes.len()) as u64 > self.max_bytes {
            self.end = 0;
            self.entries.clear();
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.path)?;
        let mut record = Vec::with_capacity(self.magic.len() + HEADER + bytes.len());
        if self.end == 0 {
            record.extend_from_slice(self.magic);
        }
        record.extend_from_slice(&key.to_le_bytes());
        record.extend_from_slice(&len.to_le_bytes());
        record.extend_from_slice(&fnv64(bytes).to_le_bytes());
        record.extend_from_slice(bytes);
        // Drop whatever follows the last good record, then write after it.
        file.set_len(self.end)?;
        file.seek(SeekFrom::Start(self.end))?;
        file.write_all(&record)?;
        self.end += record.len() as u64;
        self.entries.insert(key, Arc::from(bytes));
        Ok(())
    }
}

/// The records of a cache file and where its good part ends.
fn parse(bytes: &[u8], magic: &[u8; 8]) -> (HashMap<u128, Arc<[u8]>>, u64) {
    let mut entries = HashMap::new();
    if bytes.get(..magic.len()) != Some(magic.as_slice()) {
        return (entries, 0);
    }
    let mut at = magic.len();
    while let Some(header) = bytes.get(at..at + HEADER) {
        let key = u128::from_le_bytes(header[..16].try_into().unwrap());
        let len = u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize;
        let check = u64::from_le_bytes(header[20..28].try_into().unwrap());
        let Some(body) = bytes.get(at + HEADER..at + HEADER + len) else {
            break;
        };
        if fnv64(body) != check {
            break;
        }
        entries.insert(key, Arc::from(body));
        at += HEADER + len;
    }
    (entries, at as u64)
}

struct Fnv128(u128);

impl Fnv128 {
    fn new() -> Self {
        Self(0x6c62272e07bb014262b821756295c58d)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u128::from(b);
            self.0 = self.0.wrapping_mul(0x0000000001000000000000000000013b);
        }
    }
}

fn fnv64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hz-dx12-cache-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("cache/dx12-shaders.bin")
    }

    #[test]
    fn a_shader_kept_in_one_run_is_read_back_in_the_next() {
        let path = scratch("next");
        let vs = key(
            "fxc",
            "5_1",
            "vs",
            "main",
            "float4 main() : SV_Position { return 0; }",
        );
        let fs_ = key(
            "fxc",
            "5_1",
            "ps",
            "main",
            "float4 main() : SV_Target { return 1; }",
        );
        let mut run = Cache::load(path.clone());
        run.append(vs, b"DXBC vertex").unwrap();
        run.append(fs_, b"DXBC fragment").unwrap();
        let next = Cache::load(path.clone());
        assert_eq!(next.entries.get(&vs).map(|b| &**b), Some(&b"DXBC vertex"[..]));
        assert_eq!(
            next.entries.get(&fs_).map(|b| &**b),
            Some(&b"DXBC fragment"[..])
        );
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn each_part_of_the_compile_changes_the_key() {
        let base = key("fxc", "5_1", "vs", "main", "src");
        assert_ne!(base, key("dxc", "5_1", "vs", "main", "src"));
        assert_ne!(base, key("fxc", "6_0", "vs", "main", "src"));
        assert_ne!(base, key("fxc", "5_1", "ps", "main", "src"));
        assert_ne!(base, key("fxc", "5_1", "vs", "main2", "src"));
        assert_ne!(base, key("fxc", "5_1", "vs", "main", "src "));
        // Lengths are hashed, so moving a byte between parts changes the key.
        assert_ne!(key("ab", "c", "", "", ""), key("a", "bc", "", "", ""));
    }

    #[test]
    fn a_torn_record_is_dropped_and_the_next_one_written_over_it() {
        let path = scratch("torn");
        let a = key("fxc", "5_1", "vs", "a", "a");
        let b = key("fxc", "5_1", "vs", "b", "b");
        let c = key("fxc", "5_1", "vs", "c", "c");
        let mut run = Cache::load(path.clone());
        run.append(a, b"first").unwrap();
        run.append(b, b"second").unwrap();
        // The run is killed while it writes `b`: its last bytes never land.
        let full = fs::read(&path).unwrap();
        fs::write(&path, &full[..full.len() - 3]).unwrap();
        let mut next = Cache::load(path.clone());
        assert_eq!(next.entries.len(), 1);
        assert!(next.entries.contains_key(&a));
        next.append(c, b"third").unwrap();
        let last = Cache::load(path.clone());
        assert_eq!(last.entries.len(), 2);
        assert_eq!(last.entries.get(&c).map(|b| &**b), Some(&b"third"[..]));

        // A flipped byte fails the checksum the same way.
        let mut bytes = fs::read(&path).unwrap();
        let at = bytes.len() - 1;
        bytes[at] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert_eq!(Cache::load(path.clone()).entries.len(), 1);
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn a_file_that_is_not_a_cache_is_started_over() {
        let path = scratch("foreign");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"not a shader cache at all").unwrap();
        let mut run = Cache::load(path.clone());
        assert!(run.entries.is_empty());
        let k = key("dxc", "6_0", "cs", "main", "x");
        run.append(k, b"DXIL").unwrap();
        let next = Cache::load(path.clone());
        assert_eq!(next.entries.get(&k).map(|b| &**b), Some(&b"DXIL"[..]));
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }
}
