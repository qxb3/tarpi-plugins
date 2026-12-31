//! Local Model2Vec embeddings backed by user-supplied `.m2v` files.
//!
//! The user supplies a pre-packed `.m2v` model file; tarpi
//! never downloads models. Loaded embedders are cached per path + file
//! metadata, so repeated prompts only memory-map the model once.

use m2v::{Embedder, OpenOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Dimensions the local backend can dispatch to.
pub const SUPPORTED_DIMS: [u32; 3] = [256, 384, 512];
/// Maximum tokens pooled per input by the local Model2Vec runtime.
pub const MAX_TOKENS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub dims: usize,
    pub size: u64,
}

#[derive(Clone)]
enum Loaded {
    D256(Arc<Embedder<256>>),
    D384(Arc<Embedder<384>>),
    D512(Arc<Embedder<512>>),
}

/// A resolved, memory-mapped local model. Cloning is cheap (Arc clones).
#[derive(Clone)]
pub struct ModelHandle {
    loaded: Loaded,
    checked_at: Instant,
    version: u64,
    stamp: Stamp,
    header_crc: u32,
    canonical: PathBuf,
}

impl ModelHandle {
    /// Content/identity version for cache scoping. Changes when the file is
    /// replaced (canonical path, stamp, size).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Canonical path of the resolved model file.
    pub fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    pub fn embed_vecs(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        let mut out = Vec::with_capacity(texts.len());
        match &self.loaded {
            Loaded::D256(e) => {
                for text in texts {
                    let mut v = [0f32; 256];
                    e.embed_into(text, &mut v);
                    out.push(v.to_vec());
                }
            }
            Loaded::D384(e) => {
                for text in texts {
                    let mut v = [0f32; 384];
                    e.embed_into(text, &mut v);
                    out.push(v.to_vec());
                }
            }
            Loaded::D512(e) => {
                for text in texts {
                    let mut v = [0f32; 512];
                    e.embed_into(text, &mut v);
                    out.push(v.to_vec());
                }
            }
        }
        out
    }

    /// Embed directly into shared slices, avoiding an intermediate
    /// `Vec<Vec<f32>>` copy in the prompt caching path.
    pub fn embed_arcs(&self, texts: &[&str]) -> Vec<Arc<[f32]>> {
        let mut out = Vec::with_capacity(texts.len());
        match &self.loaded {
            Loaded::D256(e) => {
                for text in texts {
                    let mut v = [0f32; 256];
                    e.embed_into(text, &mut v);
                    out.push(Arc::from(v));
                }
            }
            Loaded::D384(e) => {
                for text in texts {
                    let mut v = [0f32; 384];
                    e.embed_into(text, &mut v);
                    out.push(Arc::from(v));
                }
            }
            Loaded::D512(e) => {
                for text in texts {
                    let mut v = [0f32; 512];
                    e.embed_into(text, &mut v);
                    out.push(Arc::from(v));
                }
            }
        }
        out
    }
}

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const MAX_MODELS: usize = 8;

fn cache() -> &'static Mutex<HashMap<PathBuf, ModelHandle>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ModelHandle>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

fn stamp_of(meta: &std::fs::Metadata) -> Stamp {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
    #[cfg(not(unix))]
    {
        Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        }
    }
}

#[derive(Clone)]
struct ValidationEntry {
    stamp: Stamp,
    result: Result<ModelInfo, String>,
}

fn validation_cache() -> &'static Mutex<HashMap<PathBuf, ValidationEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ValidationEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, ModelHandle>> {
    cache().lock().unwrap_or_else(|e| e.into_inner())
}

fn validation_lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, ValidationEntry>> {
    validation_cache().lock().unwrap_or_else(|e| e.into_inner())
}

fn model_version(canonical: &Path, stamp: &Stamp, header_crc: u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    eat(canonical.as_os_str().as_encoded_bytes());
    eat(&header_crc.to_le_bytes());
    eat(&stamp.len.to_le_bytes());
    if let Some(m) = stamp.modified {
        if let Ok(d) = m.duration_since(std::time::UNIX_EPOCH) {
            eat(&d.as_nanos().to_le_bytes());
        }
    }
    #[cfg(unix)]
    {
        eat(&stamp.dev.to_le_bytes());
        eat(&stamp.ino.to_le_bytes());
    }
    h
}

fn insert_handle(key: PathBuf, handle: ModelHandle) {
    let mut map = cache_lock();
    if !map.contains_key(&key) && map.len() >= MAX_MODELS {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, h)| h.checked_at)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, handle);
}

fn set_validation_error(canonical: &Path, stamp: Stamp, err: String) {
    let mut map = validation_lock();
    if map.len() >= 64 {
        map.clear();
    }
    map.insert(
        canonical.to_path_buf(),
        ValidationEntry {
            stamp,
            result: Err(err),
        },
    );
}
/// Expand a leading `~/` (or bare `~`) to the user's home directory.
pub fn expand_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    if cfg!(windows) {
        if let Some(rest) = trimmed.strip_prefix("~\\") {
            if let Some(home) = dirs::home_dir() {
                return home.join(rest);
            }
        }
    }
    PathBuf::from(trimmed)
}

/// Read the 64-byte `.m2v` header, returning `(dims, stored_crc32)`.
fn read_header(path: &Path) -> Result<(u32, u32), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("local embedding model: {e}"))?;
    let mut head = [0u8; 64];
    file.read_exact(&mut head)
        .map_err(|e| format!("invalid .m2v model: {e}"))?;
    if head[0..8] != m2v::format::MAGIC {
        return Err("invalid .m2v model: bad magic".to_string());
    }
    let version = u16::from_le_bytes([head[8], head[9]]);
    if version != m2v::format::VERSION_V1 {
        return Err(format!("unsupported .m2v format version: {version}"));
    }
    Ok((
        u32::from_le_bytes([head[12], head[13], head[14], head[15]]),
        u32::from_le_bytes([head[28], head[29], head[30], head[31]]),
    ))
}

/// Cheap, cached header/metadata check for a user-supplied `.m2v` file.
///
/// Full layout and CRC checksum validation is deliberately left to the
/// one-time model load ([`resolve`] / [`embed_texts`] / calibration), so the
/// UI can refresh status without re-reading a whole model on every edit.
pub fn validate(raw_path: &str) -> Result<ModelInfo, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("set model file first".to_string());
    }
    let path = expand_path(trimmed);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(e) => {
            cache_lock().remove(&path);
            return Err(format!("local embedding model: {e}"));
        }
    };
    if !meta.is_file() {
        cache_lock().remove(&path);
        return Err("local embedding model: not a file".to_string());
    }
    let stamp = stamp_of(&meta);
    let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    {
        let map = validation_lock();
        if let Some(entry) = map.get(&key) {
            if entry.stamp == stamp {
                return entry.result.clone();
            }
        }
    }
    // A changed file must not keep serving the old mmap within its refresh TTL,
    // even if the handle was cached under a different spelling/alias of the path.
    {
        let mut map = cache_lock();
        map.retain(|_, h| h.canonical != key || h.stamp == stamp);
    }
    let result = read_header(&path).and_then(|(dims, _)| {
        if !SUPPORTED_DIMS.contains(&dims) {
            return Err(format!(
                "unsupported local embedding dimensions: {dims} (supported: 256, 384, 512)"
            ));
        }
        Ok(ModelInfo {
            dims: dims as usize,
            size: meta.len(),
        })
    });
    if result.is_err() {
        let mut map = cache_lock();
        map.retain(|_, h| h.canonical != key);
    }
    {
        let mut map = validation_lock();
        if map.len() >= 64 {
            map.clear();
        }
        map.insert(
            key,
            ValidationEntry {
                stamp,
                result: result.clone(),
            },
        );
    }
    result
}

fn open_embedder_unchecked(path: &Path, dims: u32) -> Result<Loaded, String> {
    let opts = OpenOptions {
        verify_checksum: true,
        max_tokens: MAX_TOKENS,
    };
    let loaded = match dims {
        256 => Loaded::D256(Arc::new(
            Embedder::<256>::open(path, opts).map_err(|e| format!("local embedding model: {e}"))?,
        )),
        384 => Loaded::D384(Arc::new(
            Embedder::<384>::open(path, opts).map_err(|e| format!("local embedding model: {e}"))?,
        )),
        512 => Loaded::D512(Arc::new(
            Embedder::<512>::open(path, opts).map_err(|e| format!("local embedding model: {e}"))?,
        )),
        other => return Err(format!("unsupported local embedding dimensions: {other}")),
    };
    Ok(loaded)
}

fn normalized_path(raw_path: &str) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("set model file first".to_string());
    }
    Ok(expand_path(trimmed))
}

fn fresh_cached(path: &Path) -> Option<ModelHandle> {
    let map = cache_lock();
    map.get(path)
        .filter(|h| h.checked_at.elapsed() < REFRESH_INTERVAL)
        .cloned()
}

fn load_blocking(path: PathBuf) -> Result<ModelHandle, String> {
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(e) => {
            cache_lock().remove(&path);
            return Err(format!("local embedding model: {e}"));
        }
    };
    if !meta.is_file() {
        cache_lock().remove(&path);
        return Err("local embedding model: not a file".to_string());
    }
    let stamp = stamp_of(&meta);
    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let (dims, header_crc) = match read_header(&path) {
        Ok(header) => header,
        Err(e) => {
            cache_lock().retain(|_, h| h.canonical != canonical);
            set_validation_error(&canonical, stamp, e.clone());
            return Err(e);
        }
    };
    let previous = {
        let map = cache_lock();
        map.get(&path).or_else(|| map.get(&canonical)).cloned()
    };
    if let Some(prev) = previous {
        if prev.stamp == stamp && prev.canonical == canonical && prev.header_crc == header_crc {
            let handle = ModelHandle {
                checked_at: Instant::now(),
                ..prev
            };
            insert_handle(path, handle.clone());
            return Ok(handle);
        }
        // Drop stale handles cached under other path spellings for this file.
        cache_lock().retain(|_, h| h.canonical != canonical);
    }
    let result = open_embedder_unchecked(&path, dims).map(|loaded| {
        let version = model_version(&canonical, &stamp, header_crc);
        ModelHandle {
            loaded,
            checked_at: Instant::now(),
            version,
            stamp,
            header_crc,
            canonical: canonical.clone(),
        }
    });
    match result {
        Ok(handle) => {
            insert_handle(path, handle.clone());
            Ok(handle)
        }
        Err(e) => {
            // Forget any previously cached model for this path and surface the
            // full-load error in the UI's cached validation status too.
            cache_lock().retain(|_, h| h.canonical != canonical);
            set_validation_error(&canonical, stamp, e.clone());
            Err(e)
        }
    }
}

/// Resolve a local model handle for async callers.
///
/// Cache hits are a cheap map lookup with no filesystem access. On a cold
/// cache (or once per [`REFRESH_INTERVAL`]) the metadata/layout/checksum work
/// runs on a blocking worker; the returned handle embeds purely in memory.
pub fn resolve(raw_path: &str) -> Result<ModelHandle, String> {
    let path = normalized_path(raw_path)?;
    if let Some(handle) = fresh_cached(&path) {
        return Ok(handle);
    }
    load_blocking(path)
}
