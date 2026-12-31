//! Content-addressed blob staging, validation and garbage-collection helpers.
//!
//! All hashing, copying and decoding happen outside database locks and
//! transactions. In-flight temp files and placed-but-uncommitted blobs are
//! protected in memory so concurrent GC cannot delete them.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use shiori_api::{ApiError, ErrorCode, TechnicalFacts};

use crate::preview::media::{DecodedImage, MAX_IMPORT_SOURCE_BYTES, MAX_SOURCE_BYTES};
use crate::process::auth::sha256_hex;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(crate) struct RegistryState {
    tmp_paths: HashSet<PathBuf>,
    blob_refs: HashMap<String, usize>,
}

fn registry() -> &'static Mutex<RegistryState> {
    static REGISTRY: OnceLock<Mutex<RegistryState>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(RegistryState::default()))
}

fn gc_serialization() -> &'static Mutex<()> {
    static GC: OnceLock<Mutex<()>> = OnceLock::new();
    GC.get_or_init(|| Mutex::new(()))
}

fn lock_registry() -> std::sync::MutexGuard<'static, RegistryState> {
    registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Serializes GC with staging finalization and exposes the registry lock so
/// reference checks and deletions cannot race staging.
pub(crate) fn with_gc_lock<T>(f: impl FnOnce(&mut RegistryState) -> T) -> T {
    let guard = gc_serialization()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut state = lock_registry();
    let result = f(&mut state);
    drop(state);
    drop(guard);
    result
}

pub(crate) fn is_blob_protected(state: &RegistryState, sha256: &str) -> bool {
    state.blob_refs.get(sha256).copied().unwrap_or(0) > 0
}

/// Process-local protection for blobs referenced by a backup snapshot.
///
/// The guard shares the same in-memory reference counts as staged/placed
/// blobs, so GC and retention cleanup skip protected files until the snapshot
/// finishes or fails.
pub struct SnapshotProtection {
    hashes: Vec<String>,
    active: bool,
}

impl Drop for SnapshotProtection {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut state = lock_registry();
        for hash in &self.hashes {
            if let Some(count) = state.blob_refs.get_mut(hash) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    state.blob_refs.remove(hash);
                }
            }
        }
    }
}

/// Installs snapshot protection while the caller holds the GC serialization
/// lock through `with_gc_lock`.
pub(crate) fn protect_in_registry(
    state: &mut RegistryState,
    hashes: &[String],
) -> SnapshotProtection {
    for hash in hashes {
        *state.blob_refs.entry(hash.clone()).or_insert(0) += 1;
    }
    SnapshotProtection {
        hashes: hashes.to_vec(),
        active: true,
    }
}

pub(crate) fn is_tmp_protected(state: &RegistryState, path: &Path) -> bool {
    state.tmp_paths.contains(path)
}

pub fn blob_path(library_root: &Path, sha256: &str) -> PathBuf {
    let aa = if sha256.len() >= 2 {
        &sha256[..2]
    } else {
        "00"
    };
    let bb = if sha256.len() >= 4 {
        &sha256[2..4]
    } else {
        "00"
    };
    library_root.join("blobs").join(aa).join(bb).join(sha256)
}

/// Resolves a manifest `source` relative path inside an authorized import
/// root, rejecting absolute paths, `..`, drive prefixes, NUL and symlink
/// escapes. As defense in depth, resolved files may never live inside the
/// library or runtime directory.
pub fn resolve_import_source(
    root_path: &Path,
    source: &str,
    library_root: &Path,
    runtime_dir: &Path,
) -> Result<PathBuf, ApiError> {
    validate_relative_source(source)?;
    let canonical_root = fs::canonicalize(root_path).map_err(|error| {
        crate::process::log::error(
            "import_root_resolve_failed",
            &[("detail", serde_json::Value::String(error.to_string()))],
        );
        ApiError::new(ErrorCode::NotFound, "resource not found")
    })?;
    let mut candidate = canonical_root.clone();
    for segment in source.split('/') {
        candidate.push(segment);
    }
    let canonical = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        Err(_) => return Err(ApiError::new(ErrorCode::NotFound, "resource not found")),
    };
    let outside_root = || {
        ApiError::new(
            ErrorCode::OutOfScope,
            "source is outside the authorized import root",
        )
        .with_detail("reason", "source_outside_root")
    };
    if !canonical.starts_with(&canonical_root) {
        return Err(outside_root());
    }
    let library_canonical =
        fs::canonicalize(library_root).unwrap_or_else(|_| library_root.to_path_buf());
    let runtime_canonical =
        fs::canonicalize(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    if canonical.starts_with(&library_canonical) || canonical.starts_with(&runtime_canonical) {
        return Err(outside_root());
    }
    let metadata = fs::metadata(&canonical)
        .map_err(|_| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if !metadata.is_file() {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    Ok(canonical)
}

fn validate_relative_source(source: &str) -> Result<(), ApiError> {
    let invalid = |reason: &'static str| {
        ApiError::new(ErrorCode::InvalidRequest, "source path is invalid")
            .with_detail("field", "source")
            .with_detail("reason", reason)
    };
    if source.is_empty() || source.contains('\0') || source.contains('\\') {
        return Err(invalid("invalid_source"));
    }
    if source.starts_with('/') {
        return Err(invalid("invalid_source"));
    }
    if source.as_bytes().get(1) == Some(&b':') {
        return Err(invalid("invalid_source"));
    }
    for segment in source.split('/') {
        if segment.is_empty() || segment == ".." || segment.contains(':') {
            return Err(invalid("invalid_source"));
        }
    }
    Ok(())
}

/// A source file copied to a private temp file and validated as PNG, not yet
/// placed in the content-addressed store.
pub struct StagedBlob {
    library_root: PathBuf,
    temp_path: PathBuf,
    temp_registered: bool,
    pub sha256: String,
    pub size_bytes: u64,
    pub decoded: DecodedImage,
    pub source_name: String,
}

impl StagedBlob {
    pub fn technical_facts(&self) -> TechnicalFacts {
        self.decoded
            .technical_facts(self.sha256.clone(), self.size_bytes)
    }

    pub fn temp_path(&self) -> &Path {
        &self.temp_path
    }
}

impl Drop for StagedBlob {
    fn drop(&mut self) {
        if self.temp_registered {
            let _ = fs::remove_file(&self.temp_path);
            let mut state = lock_registry();
            state.tmp_paths.remove(&self.temp_path);
        }
    }
}

/// Protects a placed blob until the referencing transaction commits (or the
/// caller decides to abandon it).
pub struct PlacedBlob {
    pub sha256: String,
    pub size_bytes: u64,
    pub technical_facts: TechnicalFacts,
    pub blob_path: PathBuf,
    /// True when this call wrote new bytes instead of reusing an existing
    /// identical blob.
    pub created: bool,
    active: bool,
}

impl Drop for PlacedBlob {
    fn drop(&mut self) {
        if self.active {
            let mut state = lock_registry();
            if let Some(count) = state.blob_refs.get_mut(&self.sha256) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    state.blob_refs.remove(&self.sha256);
                }
            }
        }
    }
}

/// Copies `source_path` into `<library>/tmp`, hashing and validating PNG facts
/// while never holding a database lock.
pub fn stage_source_file(
    library_root: &Path,
    source_path: &Path,
    source_name: String,
) -> Result<StagedBlob, ApiError> {
    let tmp_dir = library_root.join("tmp");
    ensure_private_dir(&tmp_dir)?;
    let temp_path = reserve_temp_path(&tmp_dir)?;
    let result = (|| -> Result<StagedBlob, ApiError> {
        let mut source = File::open(source_path)
            .map_err(|_| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut temp = options.open(&temp_path).map_err(|error| {
            crate::process::log::error(
                "temp_blob_create_failed",
                &[("detail", serde_json::Value::String(error.to_string()))],
            );
            ApiError::new(ErrorCode::Internal, "failed to stage source file")
        })?;
        let mut hasher = sha2::Sha256::new();
        use sha2::Digest;
        let mut buffer = [0u8; 64 * 1024];
        let mut size_bytes = 0u64;
        loop {
            let read = source
                .read(&mut buffer)
                .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;
            if read == 0 {
                break;
            }
            size_bytes += read as u64;
            if size_bytes > MAX_SOURCE_BYTES {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "source file exceeds 64 MiB limit",
                )
                .with_detail("reason", "file_too_large")
                .with_detail("field", "source")
                .with_detail("max_bytes", MAX_SOURCE_BYTES));
            }
            hasher.update(&buffer[..read]);
            temp.write_all(&buffer[..read])
                .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to stage source file"))?;
        }
        temp.sync_all()
            .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to stage source file"))?;
        drop(temp);
        let sha256 = hex::encode(hasher.finalize());
        let staging_delay = crate::process::fault::blob_staging_delay();
        if !staging_delay.is_zero() {
            std::thread::sleep(staging_delay);
        }
        let decoded = crate::preview::media::inspect_still_image_file(&temp_path, size_bytes)?;
        Ok(StagedBlob {
            library_root: library_root.to_path_buf(),
            temp_path: temp_path.clone(),
            temp_registered: true,
            sha256,
            size_bytes,
            decoded,
            source_name,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
        let mut state = lock_registry();
        state.tmp_paths.remove(&temp_path);
    }
    result
}

/// Raw-file variant of `stage_source_file` for non-raster package files.
/// Bytes are copied and hashed without PNG decoding; technical facts are
/// neutral (zero geometry) and carry the detected MIME.
pub struct RawStagedBlob {
    library_root: PathBuf,
    temp_path: PathBuf,
    temp_registered: bool,
    pub sha256: String,
    pub size_bytes: u64,
    pub source_name: String,
    pub mime: String,
}

impl RawStagedBlob {
    pub fn temp_path(&self) -> &Path {
        &self.temp_path
    }

    pub fn finalize(mut self) -> Result<PlacedBlob, ApiError> {
        let dest = blob_path(&self.library_root, &self.sha256);
        let parent = dest
            .parent()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "invalid blob destination path"))?;
        ensure_private_dir(parent)?;
        {
            let mut state = lock_registry();
            *state.blob_refs.entry(self.sha256.clone()).or_insert(0) += 1;
        }
        let mut created = false;
        let placement: Result<(), ApiError> = (|| {
            if dest.exists() {
                match crate::preview::media::file_sha256(&dest) {
                    Ok((existing_hash, existing_size))
                        if existing_hash == self.sha256 && existing_size == self.size_bytes =>
                    {
                        let _ = fs::remove_file(&self.temp_path);
                        set_file_private(&dest);
                        sync_parent_dir(parent);
                        return Ok(());
                    }
                    _ => {
                        let _ = fs::remove_file(&dest);
                    }
                }
            }
            created = true;
            if let Err(error) = fs::rename(&self.temp_path, &dest) {
                if error.kind() == io::ErrorKind::AlreadyExists
                    || error.kind() == io::ErrorKind::PermissionDenied
                {
                    let _ = fs::remove_file(&dest);
                    fs::rename(&self.temp_path, &dest)
                        .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to place blob"))?;
                } else {
                    return Err(ApiError::new(ErrorCode::Internal, "failed to place blob"));
                }
            }
            set_file_private(&dest);
            sync_parent_dir(parent);
            Ok(())
        })();
        match placement {
            Ok(()) => {
                if self.temp_registered {
                    self.temp_registered = false;
                    let mut state = lock_registry();
                    state.tmp_paths.remove(&self.temp_path);
                }
                let technical_facts = crate::content::neutral_facts(
                    self.mime.clone(),
                    self.size_bytes,
                    self.sha256.clone(),
                );
                let finalize_delay = crate::process::fault::blob_finalize_delay();
                if !finalize_delay.is_zero() {
                    std::thread::sleep(finalize_delay);
                }
                crate::process::fault::trigger("import.after_blob_staged_before_tx");
                Ok(PlacedBlob {
                    sha256: self.sha256.clone(),
                    size_bytes: self.size_bytes,
                    technical_facts,
                    blob_path: dest,
                    created,
                    active: true,
                })
            }
            Err(error) => {
                let mut state = lock_registry();
                if let Some(count) = state.blob_refs.get_mut(&self.sha256) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        state.blob_refs.remove(&self.sha256);
                    }
                }
                drop(state);
                if self.temp_registered {
                    let _ = fs::remove_file(&self.temp_path);
                    let mut state = lock_registry();
                    state.tmp_paths.remove(&self.temp_path);
                    self.temp_registered = false;
                }
                Err(error)
            }
        }
    }
}

impl Drop for RawStagedBlob {
    fn drop(&mut self) {
        if self.temp_registered {
            let _ = fs::remove_file(&self.temp_path);
            let mut state = lock_registry();
            state.tmp_paths.remove(&self.temp_path);
        }
    }
}

pub fn stage_raw_source_file(
    library_root: &Path,
    source_path: &Path,
    source_name: String,
    mime: String,
) -> Result<RawStagedBlob, ApiError> {
    let tmp_dir = library_root.join("tmp");
    ensure_private_dir(&tmp_dir)?;
    let temp_path = reserve_temp_path(&tmp_dir)?;
    let result = (|| -> Result<RawStagedBlob, ApiError> {
        let mut source = File::open(source_path)
            .map_err(|_| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut temp = options.open(&temp_path).map_err(|error| {
            crate::process::log::error(
                "temp_blob_create_failed",
                &[("detail", serde_json::Value::String(error.to_string()))],
            );
            ApiError::new(ErrorCode::Internal, "failed to stage source file")
        })?;
        let mut hasher = sha2::Sha256::new();
        use sha2::Digest;
        let mut buffer = [0u8; 64 * 1024];
        let mut size_bytes = 0u64;
        loop {
            let read = source
                .read(&mut buffer)
                .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;
            if read == 0 {
                break;
            }
            size_bytes += read as u64;
            if size_bytes > MAX_IMPORT_SOURCE_BYTES {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "source file exceeds {} MiB limit",
                        MAX_IMPORT_SOURCE_BYTES / (1024 * 1024)
                    ),
                )
                .with_detail("reason", "file_too_large")
                .with_detail("field", "source")
                .with_detail("max_bytes", MAX_IMPORT_SOURCE_BYTES));
            }
            hasher.update(&buffer[..read]);
            temp.write_all(&buffer[..read])
                .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to stage source file"))?;
        }
        temp.sync_all()
            .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to stage source file"))?;
        drop(temp);
        let sha256 = hex::encode(hasher.finalize());
        let staging_delay = crate::process::fault::blob_staging_delay();
        if !staging_delay.is_zero() {
            std::thread::sleep(staging_delay);
        }
        Ok(RawStagedBlob {
            library_root: library_root.to_path_buf(),
            temp_path: temp_path.clone(),
            temp_registered: true,
            sha256,
            size_bytes,
            source_name,
            mime,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
        let mut state = lock_registry();
        state.tmp_paths.remove(&temp_path);
    }
    result
}

/// Stages raw file bytes already read by the caller so the parsed content and
/// the committed blob are guaranteed to come from the same byte snapshot.
pub fn stage_raw_bytes(
    library_root: &Path,
    bytes: &[u8],
    source_name: String,
    mime: String,
) -> Result<RawStagedBlob, ApiError> {
    if bytes.len() as u64 > MAX_IMPORT_SOURCE_BYTES {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!(
                "source file exceeds {} MiB limit",
                MAX_IMPORT_SOURCE_BYTES / (1024 * 1024)
            ),
        )
        .with_detail("reason", "file_too_large")
        .with_detail("field", "source")
        .with_detail("max_bytes", MAX_IMPORT_SOURCE_BYTES));
    }
    let tmp_dir = library_root.join("tmp");
    ensure_private_dir(&tmp_dir)?;
    let temp_path = reserve_temp_path(&tmp_dir)?;
    let result = (|| -> Result<RawStagedBlob, ApiError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut temp = options.open(&temp_path).map_err(|error| {
            crate::process::log::error(
                "temp_blob_create_failed",
                &[("detail", serde_json::Value::String(error.to_string()))],
            );
            ApiError::new(ErrorCode::Internal, "failed to stage source file")
        })?;
        temp.write_all(bytes)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to stage source file"))?;
        temp.sync_all()
            .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to stage source file"))?;
        drop(temp);
        let sha256 = sha256_hex(bytes);
        let staging_delay = crate::process::fault::blob_staging_delay();
        if !staging_delay.is_zero() {
            std::thread::sleep(staging_delay);
        }
        Ok(RawStagedBlob {
            library_root: library_root.to_path_buf(),
            temp_path: temp_path.clone(),
            temp_registered: true,
            sha256,
            size_bytes: bytes.len() as u64,
            source_name,
            mime,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
        let mut state = lock_registry();
        state.tmp_paths.remove(&temp_path);
    }
    result
}

fn reserve_temp_path(tmp_dir: &Path) -> Result<PathBuf, ApiError> {
    let counter = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "stage-{}-{}-{}.tmp",
        std::process::id(),
        counter,
        uuid::Uuid::new_v4()
    );
    let path = tmp_dir.join(name);
    let mut state = lock_registry();
    state.tmp_paths.insert(path.clone());
    Ok(path)
}

impl StagedBlob {
    /// Atomically places the staged bytes into the content-addressed store.
    /// Existing blobs with matching bytes are reused.
    pub fn finalize(mut self) -> Result<PlacedBlob, ApiError> {
        let dest = blob_path(&self.library_root, &self.sha256);
        let parent = dest
            .parent()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "invalid blob destination path"))?;
        ensure_private_dir(parent)?;
        {
            let mut state = lock_registry();
            *state.blob_refs.entry(self.sha256.clone()).or_insert(0) += 1;
        }
        let mut created = false;
        let placement: Result<(), ApiError> = (|| {
            if dest.exists() {
                match crate::preview::media::file_sha256(&dest) {
                    Ok((existing_hash, existing_size))
                        if existing_hash == self.sha256 && existing_size == self.size_bytes =>
                    {
                        let _ = fs::remove_file(&self.temp_path);
                        set_file_private(&dest);
                        sync_parent_dir(parent);
                        return Ok(());
                    }
                    _ => {
                        // Corrupted or partial existing blob: replace it with
                        // the freshly verified staged bytes.
                        let _ = fs::remove_file(&dest);
                    }
                }
            }
            created = true;
            if let Err(error) = fs::rename(&self.temp_path, &dest) {
                // Cross-device should not happen inside one library, but a
                // fallback copy keeps Windows replace semantics working.
                if error.kind() == io::ErrorKind::AlreadyExists
                    || error.kind() == io::ErrorKind::PermissionDenied
                {
                    let _ = fs::remove_file(&dest);
                    fs::rename(&self.temp_path, &dest)
                        .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to place blob"))?;
                } else {
                    return Err(ApiError::new(ErrorCode::Internal, "failed to place blob"));
                }
            }
            set_file_private(&dest);
            sync_parent_dir(parent);
            Ok(())
        })();
        match placement {
            Ok(()) => {
                if self.temp_registered {
                    self.temp_registered = false;
                    let mut state = lock_registry();
                    state.tmp_paths.remove(&self.temp_path);
                }
                let sha256 = self.sha256.clone();
                let size_bytes = self.size_bytes;
                let technical_facts = self.technical_facts();
                self.temp_registered = false;
                let finalize_delay = crate::process::fault::blob_finalize_delay();
                if !finalize_delay.is_zero() {
                    std::thread::sleep(finalize_delay);
                }
                // Shared crash point for replace_content and import workers:
                // the blob is atomically placed, no authority transaction began.
                crate::process::fault::trigger("import.after_blob_staged_before_tx");
                Ok(PlacedBlob {
                    sha256,
                    size_bytes,
                    technical_facts,
                    blob_path: dest,
                    created,
                    active: true,
                })
            }
            Err(error) => {
                let mut state = lock_registry();
                if let Some(count) = state.blob_refs.get_mut(&self.sha256) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        state.blob_refs.remove(&self.sha256);
                    }
                }
                drop(state);
                if self.temp_registered {
                    let _ = fs::remove_file(&self.temp_path);
                    let mut state = lock_registry();
                    state.tmp_paths.remove(&self.temp_path);
                    self.temp_registered = false;
                }
                Err(error)
            }
        }
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), ApiError> {
    if path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(path).map_err(|_| {
            ApiError::new(ErrorCode::Internal, "failed to create library subdirectory")
        })?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path).map_err(|_| {
            ApiError::new(ErrorCode::Internal, "failed to create library subdirectory")
        })?;
    }
    Ok(())
}

fn set_file_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    if let Ok(dir) = File::open(path) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) {}

/// Reads the canonical sha256 hex string from a blob file path.
pub fn hash_from_blob_file(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if name.len() == 64
        && name
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        Some(name.to_string())
    } else {
        None
    }
}

/// Computes a deterministic cache key helper (sha256 of canonical text).
pub fn cache_key(parts: &[&str]) -> String {
    sha256_hex(parts.join("\u{1f}"))
}
