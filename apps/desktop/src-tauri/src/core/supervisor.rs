//! Multi-Core supervision: every library/runtime gets its own lifecycle lock
//! and status entry. The desktop may start or adopt several Cores at once;
//! switching the active library only changes request routing and never stops
//! other Cores or managed MCP endpoints.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde::Serialize;
use shiori_api::{AdminServerInfo, ApiError, ErrorCode};
use shiori_hub::Hub;
use shiori_hub::state::LibraryRecord;

use super::errors::{invalid_request, result_error_reason};
use super::paths::{
    check_paths, normalized_path_key, parse_optional_absolute_dir, paths_overlap,
    resolve_start_runtime_dir, same_path,
};
use super::{
    LOCK_RELEASE_DELAY, LOCK_RELEASE_RETRY_DELAY, SHUTDOWN_TIMEOUT, launch_core_at, probe_optional,
    shutdown_core_at, wait_endpoints_gone,
};
use crate::hub::hub_error_to_api;
use crate::{StartResult, StopResult, read_copy, write_lock};

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct CoreFlags {
    pub owned: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CoreStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_dir: Option<String>,
    pub runtime_dir: String,
    pub online: bool,
    pub owned: bool,
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CoreListResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_runtime_dir: Option<String>,
    pub cores: Vec<CoreStatus>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedCore {
    pub alias: Option<String>,
    pub library_id: Option<String>,
    pub library_dir: Option<String>,
    pub runtime_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) struct UploadTarget {
    pub runtime_dir: PathBuf,
    pub library_id: Option<String>,
}

impl UploadTarget {
    pub(crate) fn key(&self) -> String {
        self.library_id
            .clone()
            .unwrap_or_else(|| normalized_path_key(&self.runtime_dir))
    }
}

#[derive(Debug, Clone)]
struct KnownCore {
    library_id: Option<String>,
    library_dir: Option<String>,
    runtime_dir: String,
    last_schema_version: Option<u32>,
    last_tenant_id: Option<String>,
}

#[derive(Default)]
struct SupervisorEntries {
    owned: HashSet<String>,
    known: HashMap<String, KnownCore>,
}

pub(crate) struct CoreSupervisor {
    active: RwLock<Option<PathBuf>>,
    config_dir: PathBuf,
    hub_dir: PathBuf,
    binary_override: Option<PathBuf>,
    entries: Mutex<SupervisorEntries>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

fn fnv1a(value: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn not_connected_error() -> ApiError {
    ApiError::new(
        ErrorCode::Unauthenticated,
        "not connected to a Core runtime",
    )
    .with_detail("reason", "not_connected")
}

fn library_not_found(spec: &str) -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        format!("library `{spec}` is not registered"),
    )
    .with_detail("field", "library_id")
    .with_detail("reason", "library_not_found")
    .with_detail("library_id", spec.to_string())
}

fn hub_record_for_spec<'a>(records: &'a [LibraryRecord], spec: &str) -> Option<&'a LibraryRecord> {
    let spec = spec.trim();
    records
        .iter()
        .find(|record| record.alias == spec || record.library_id == spec)
}

fn hub_record_for_library<'a>(
    records: &'a [LibraryRecord],
    library: &Path,
) -> Option<&'a LibraryRecord> {
    records
        .iter()
        .find(|record| same_path(Path::new(&record.library_dir), library))
}

fn hub_record_for_runtime<'a>(
    records: &'a [LibraryRecord],
    runtime: &Path,
) -> Option<&'a LibraryRecord> {
    records
        .iter()
        .find(|record| same_path(Path::new(&record.runtime_dir), runtime))
}

impl CoreSupervisor {
    pub(crate) fn new(config_dir: PathBuf, hub_dir: PathBuf) -> Self {
        Self {
            active: RwLock::new(None),
            config_dir,
            hub_dir,
            binary_override: None,
            entries: Mutex::new(SupervisorEntries::default()),
            locks: Mutex::new(HashMap::new()),
        }
    }

    /// Test helper: pin the Core executable instead of resolving it next to
    /// the desktop binary.
    #[cfg(test)]
    pub(crate) fn with_binary(mut self, binary: Option<PathBuf>) -> Self {
        self.binary_override = binary;
        self
    }

    fn binary<'a>(&'a self, explicit: Option<&'a Path>) -> Option<&'a Path> {
        explicit.or(self.binary_override.as_deref())
    }

    pub(crate) fn active_runtime(&self) -> Option<PathBuf> {
        read_copy(&self.active)
    }

    pub(crate) fn set_active(&self, runtime: &Path) {
        *write_lock(&self.active) = Some(runtime.to_path_buf());
    }

    pub(crate) fn clear_active(&self) {
        *write_lock(&self.active) = None;
    }

    fn hub_records(&self) -> Result<Vec<LibraryRecord>, ApiError> {
        Hub::new(&self.hub_dir)
            .library_list()
            .map(|result| result.libraries)
            .map_err(hub_error_to_api)
    }

    fn lock_for(&self, runtime: &Path) -> Arc<Mutex<()>> {
        let key = normalized_path_key(runtime);
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn observe(&self, runtime: &Path, info: &AdminServerInfo, owned: bool) {
        let key = normalized_path_key(runtime);
        let runtime_dir = if info.runtime_dir.trim().is_empty() {
            runtime.display().to_string()
        } else {
            info.runtime_dir.clone()
        };
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if owned {
            entries.owned.insert(key.clone());
        }
        entries.known.insert(
            key,
            KnownCore {
                library_id: Some(info.server.library_id.clone()),
                library_dir: (!info.library_path.trim().is_empty())
                    .then(|| info.library_path.clone()),
                runtime_dir,
                last_schema_version: Some(info.server.library_schema_version),
                last_tenant_id: info.tenant_id.clone(),
            },
        );
    }

    fn mark_offline(&self, runtime: &Path, clear_owned: bool) {
        let key = normalized_path_key(runtime);
        {
            let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            if clear_owned {
                entries.owned.remove(&key);
            }
        }
        let active_key = self.active_runtime().map(|path| normalized_path_key(&path));
        if active_key.as_deref() == Some(key.as_str()) {
            self.clear_active();
        }
    }

    pub(crate) fn flags_at(&self, runtime_dir: &str) -> CoreFlags {
        let key = normalized_path_key(Path::new(runtime_dir));
        let active = self
            .active_runtime()
            .is_some_and(|path| normalized_path_key(&path) == key);
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        CoreFlags {
            owned: entries.owned.contains(&key),
            active,
        }
    }

    pub(crate) fn resolve_library(&self, spec: &str) -> Result<ResolvedCore, ApiError> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(invalid_request(
                "missing_field",
                "library_id",
                "library_id is required",
            ));
        }
        let records = self.hub_records()?;
        if let Some(record) = hub_record_for_spec(&records, spec) {
            return Ok(ResolvedCore {
                alias: Some(record.alias.clone()),
                library_id: Some(record.library_id.clone()),
                library_dir: Some(record.library_dir.clone()),
                runtime_dir: PathBuf::from(&record.runtime_dir),
            });
        }
        let known = {
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            entries
                .known
                .values()
                .find(|known| known.library_id.as_deref() == Some(spec))
                .cloned()
        };
        if let Some(known) = known {
            return Ok(ResolvedCore {
                alias: None,
                library_id: known.library_id.or_else(|| Some(spec.to_string())),
                library_dir: known.library_dir,
                runtime_dir: PathBuf::from(&known.runtime_dir),
            });
        }
        Err(library_not_found(spec))
    }

    pub(crate) fn resolve_request_runtime(
        &self,
        library_id: Option<&str>,
    ) -> Result<PathBuf, ApiError> {
        match library_id.map(str::trim).filter(|value| !value.is_empty()) {
            Some(spec) => Ok(self.resolve_library(spec)?.runtime_dir),
            None => self.active_runtime().ok_or_else(not_connected_error),
        }
    }

    pub(crate) fn upload_target(&self, library_id: Option<&str>) -> Result<UploadTarget, ApiError> {
        if let Some(spec) = library_id.map(str::trim).filter(|value| !value.is_empty()) {
            let resolved = self.resolve_library(spec)?;
            return Ok(UploadTarget {
                runtime_dir: resolved.runtime_dir,
                library_id: resolved.library_id.or_else(|| Some(spec.to_string())),
            });
        }
        let runtime_dir = self.active_runtime().ok_or_else(not_connected_error)?;
        let records = self.hub_records().unwrap_or_default();
        let mut resolved_library_id =
            hub_record_for_runtime(&records, &runtime_dir).map(|record| record.library_id.clone());
        if resolved_library_id.is_none() {
            let key = normalized_path_key(&runtime_dir);
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(known) = entries.known.get(&key) {
                resolved_library_id = known.library_id.clone();
            }
        }
        if resolved_library_id.is_none()
            && let Ok(Some(info)) = probe_optional(&runtime_dir)
        {
            resolved_library_id = Some(info.server.library_id);
        }
        Ok(UploadTarget {
            runtime_dir,
            library_id: resolved_library_id,
        })
    }

    fn resolved_from_runtime(&self, runtime: &Path, records: &[LibraryRecord]) -> ResolvedCore {
        if let Some(record) = hub_record_for_runtime(records, runtime) {
            return ResolvedCore {
                alias: Some(record.alias.clone()),
                library_id: Some(record.library_id.clone()),
                library_dir: Some(record.library_dir.clone()),
                runtime_dir: runtime.to_path_buf(),
            };
        }
        let key = normalized_path_key(runtime);
        let known = {
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            entries.known.get(&key).cloned()
        };
        if let Some(known) = known {
            return ResolvedCore {
                alias: None,
                library_id: known.library_id,
                library_dir: known.library_dir,
                runtime_dir: runtime.to_path_buf(),
            };
        }
        ResolvedCore {
            alias: None,
            library_id: None,
            library_dir: None,
            runtime_dir: runtime.to_path_buf(),
        }
    }

    pub(crate) fn status(
        &self,
        library_id: Option<&str>,
        runtime_dir: Option<&str>,
    ) -> Result<CoreStatus, ApiError> {
        let records = self.hub_records().unwrap_or_default();
        let resolved = match (
            library_id.map(str::trim).filter(|value| !value.is_empty()),
            parse_optional_absolute_dir(runtime_dir, "runtime_dir")?,
        ) {
            (Some(spec), explicit_runtime) => {
                let mut resolved = self.resolve_library(spec)?;
                if let Some(runtime) = explicit_runtime {
                    resolved.runtime_dir = runtime;
                }
                resolved
            }
            (None, Some(runtime)) => self.resolved_from_runtime(&runtime, &records),
            (None, None) => {
                let runtime = self.active_runtime().ok_or_else(not_connected_error)?;
                self.resolved_from_runtime(&runtime, &records)
            }
        };
        Ok(self.status_for_resolved(&resolved, &records))
    }

    fn status_for_resolved(
        &self,
        resolved: &ResolvedCore,
        records: &[LibraryRecord],
    ) -> CoreStatus {
        let runtime_dir = resolved.runtime_dir.clone();
        let key = normalized_path_key(&runtime_dir);
        let active = self
            .active_runtime()
            .is_some_and(|path| normalized_path_key(&path) == key);
        let (owned, known) = {
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            (
                entries.owned.contains(&key),
                entries.known.get(&key).cloned(),
            )
        };
        let hub_record = hub_record_for_runtime(records, &runtime_dir).or_else(|| {
            resolved
                .library_id
                .as_deref()
                .and_then(|spec| hub_record_for_spec(records, spec))
        });
        let alias = hub_record
            .map(|record| record.alias.clone())
            .or_else(|| resolved.alias.clone());
        let expected_library_id = hub_record
            .map(|record| record.library_id.clone())
            .or_else(|| resolved.library_id.clone())
            .or_else(|| known.as_ref().and_then(|known| known.library_id.clone()));
        let expected_library_dir = hub_record
            .map(|record| record.library_dir.clone())
            .or_else(|| resolved.library_dir.clone())
            .or_else(|| known.as_ref().and_then(|known| known.library_dir.clone()));
        let runtime_text = if runtime_dir.as_os_str().is_empty() {
            String::new()
        } else {
            runtime_dir.display().to_string()
        };
        match probe_optional(&runtime_dir) {
            Ok(Some(info)) => {
                let mut error_code = None;
                let mut error = None;
                if let Some(expected) = expected_library_id.as_deref()
                    && info.server.library_id != expected
                {
                    error_code = Some("library_mismatch".to_string());
                    error = Some(format!(
                        "Core serves library {} but registration expects {expected}",
                        info.server.library_id
                    ));
                } else if let Some(expected) = expected_library_dir.as_deref()
                    && !info.library_path.trim().is_empty()
                    && !same_path(Path::new(expected), Path::new(&info.library_path))
                {
                    error_code = Some("library_mismatch".to_string());
                    error = Some(format!(
                        "Core serves library path {} but registration expects {expected}",
                        info.library_path
                    ));
                }
                CoreStatus {
                    alias,
                    library_id: Some(info.server.library_id.clone()),
                    library_dir: (!info.library_path.trim().is_empty())
                        .then_some(info.library_path.clone())
                        .or(expected_library_dir),
                    runtime_dir: if info.runtime_dir.trim().is_empty() {
                        runtime_text
                    } else {
                        info.runtime_dir.clone()
                    },
                    online: true,
                    owned,
                    active,
                    schema_version: Some(info.server.library_schema_version),
                    pid: info.server.pid,
                    tenant_id: info.tenant_id.clone(),
                    error_code,
                    error,
                }
            }
            Ok(None) => CoreStatus {
                alias,
                library_id: expected_library_id
                    .or_else(|| known.as_ref().and_then(|known| known.library_id.clone())),
                library_dir: expected_library_dir
                    .or_else(|| known.as_ref().and_then(|known| known.library_dir.clone())),
                runtime_dir: known
                    .as_ref()
                    .map(|known| known.runtime_dir.clone())
                    .unwrap_or(runtime_text),
                online: false,
                owned,
                active,
                schema_version: known.as_ref().and_then(|known| known.last_schema_version),
                pid: None,
                tenant_id: known
                    .as_ref()
                    .and_then(|known| known.last_tenant_id.clone()),
                error_code: None,
                error: None,
            },
            Err(api) => {
                let code = api
                    .details
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| api.code.as_str().to_string());
                CoreStatus {
                    alias,
                    library_id: expected_library_id
                        .or_else(|| known.as_ref().and_then(|known| known.library_id.clone())),
                    library_dir: expected_library_dir
                        .or_else(|| known.as_ref().and_then(|known| known.library_dir.clone())),
                    runtime_dir: known
                        .as_ref()
                        .map(|known| known.runtime_dir.clone())
                        .unwrap_or(runtime_text),
                    online: false,
                    owned,
                    active,
                    schema_version: known.as_ref().and_then(|known| known.last_schema_version),
                    pid: None,
                    tenant_id: known
                        .as_ref()
                        .and_then(|known| known.last_tenant_id.clone()),
                    error_code: Some(code),
                    error: Some(api.message),
                }
            }
        }
    }

    pub(crate) fn list(&self) -> Result<CoreListResult, ApiError> {
        let active_runtime = self.active_runtime();
        let records = self.hub_records().unwrap_or_default();
        let mut statuses = Vec::new();
        let mut seen = HashSet::new();
        for record in &records {
            let resolved = ResolvedCore {
                alias: Some(record.alias.clone()),
                library_id: Some(record.library_id.clone()),
                library_dir: Some(record.library_dir.clone()),
                runtime_dir: PathBuf::from(&record.runtime_dir),
            };
            let status = self.status_for_resolved(&resolved, &records);
            seen.insert(normalized_path_key(&resolved.runtime_dir));
            statuses.push(status);
        }
        let known_snapshot = {
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            entries
                .known
                .iter()
                .map(|(key, known)| (key.clone(), known.clone()))
                .collect::<Vec<_>>()
        };
        for (key, known) in known_snapshot {
            if seen.contains(&key) {
                continue;
            }
            let runtime = PathBuf::from(&known.runtime_dir);
            let resolved = ResolvedCore {
                alias: None,
                library_id: known.library_id,
                library_dir: known.library_dir,
                runtime_dir: runtime,
            };
            let status = self.status_for_resolved(&resolved, &records);
            seen.insert(key);
            statuses.push(status);
        }
        if let Some(active) = &active_runtime {
            let key = normalized_path_key(active);
            if !seen.contains(&key) {
                let resolved = self.resolved_from_runtime(active, &records);
                statuses.push(self.status_for_resolved(&resolved, &records));
            }
        }
        statuses.sort_by(|left, right| {
            left.alias
                .cmp(&right.alias)
                .then(left.library_id.cmp(&right.library_id))
                .then(left.library_dir.cmp(&right.library_dir))
                .then(left.runtime_dir.cmp(&right.runtime_dir))
        });
        Ok(CoreListResult {
            active_runtime_dir: active_runtime.map(|path| path.display().to_string()),
            cores: statuses,
        })
    }

    pub(crate) fn status_for_library(&self, library_id: &str) -> Option<CoreStatus> {
        self.status(Some(library_id), None).ok()
    }

    pub(crate) fn observe_connected(&self, runtime: &Path, info: &AdminServerInfo) {
        self.observe(runtime, info, false);
        self.set_active(runtime);
    }

    fn allocate_runtime_dir(&self, library: &Path) -> Result<PathBuf, ApiError> {
        let key = normalized_path_key(library);
        let hash = fnv1a(&key);
        let primary = self
            .config_dir
            .join("runtimes")
            .join(format!("lib-{hash:016x}"));
        if !paths_overlap(library, &primary).unwrap_or(false) {
            return Ok(primary);
        }
        let fallback = std::env::temp_dir()
            .join("shiori-desktop-runtimes")
            .join(format!("lib-{hash:016x}"));
        if !paths_overlap(library, &fallback).unwrap_or(false) {
            return Ok(fallback);
        }
        Err(invalid_request(
            "paths_overlap",
            "runtime_dir",
            "runtime directory must not overlap library directory",
        )
        .with_detail("library_dir", library.display().to_string()))
    }

    /// Runtime directory used when registering a library from the console:
    /// reuse a matching running Core (or an existing registration), otherwise
    /// allocate a per-library runtime under the desktop config directory.
    pub(crate) fn runtime_for_registration(&self, library: &Path) -> Result<PathBuf, ApiError> {
        let records = self.hub_records().unwrap_or_default();
        if let Some(record) = hub_record_for_library(&records, library) {
            return Ok(PathBuf::from(&record.runtime_dir));
        }
        let known_match = {
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            entries
                .known
                .values()
                .find(|known| {
                    known
                        .library_dir
                        .as_deref()
                        .is_some_and(|dir| same_path(Path::new(dir), library))
                })
                .map(|known| PathBuf::from(&known.runtime_dir))
        };
        if let Some(runtime) = known_match {
            return Ok(runtime);
        }
        let default_runtime = resolve_start_runtime_dir(None)?;
        if let Ok(Some(info)) = probe_optional(&default_runtime)
            && !info.library_path.trim().is_empty()
            && same_path(Path::new(&info.library_path), library)
        {
            return Ok(default_runtime);
        }
        let slot = self.allocate_runtime_dir(library)?;
        if let Ok(Some(info)) = probe_optional(&slot) {
            if info.library_path.trim().is_empty()
                || same_path(Path::new(&info.library_path), library)
            {
                return Ok(slot);
            }
            return Err(invalid_request(
                "runtime_conflict",
                "runtime_dir",
                format!(
                    "runtime {} already serves another library {}",
                    slot.display(),
                    info.library_path
                ),
            )
            .with_detail("runtime_dir", slot.display().to_string())
            .with_detail("running_library_path", info.library_path));
        }
        Ok(slot)
    }

    fn select_runtime_for_start(
        &self,
        library: &Path,
        hub_record: Option<&LibraryRecord>,
        known_match: Option<&KnownCore>,
    ) -> Result<PathBuf, ApiError> {
        if let Some(record) = hub_record {
            return Ok(PathBuf::from(&record.runtime_dir));
        }
        if let Some(known) = known_match {
            return Ok(PathBuf::from(&known.runtime_dir));
        }
        let default_runtime = resolve_start_runtime_dir(None)?;
        match probe_optional(&default_runtime)? {
            Some(info) => {
                if !info.library_path.trim().is_empty()
                    && same_path(Path::new(&info.library_path), library)
                {
                    Ok(default_runtime)
                } else {
                    self.allocate_runtime_dir(library)
                }
            }
            None => Ok(default_runtime),
        }
    }

    fn find_known_by_library(&self, library: &Path) -> Option<KnownCore> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .known
            .values()
            .find(|known| {
                known
                    .library_dir
                    .as_deref()
                    .is_some_and(|dir| same_path(Path::new(dir), library))
            })
            .cloned()
    }

    fn find_known_by_id(&self, library_id: &str) -> Option<KnownCore> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .known
            .values()
            .find(|known| known.library_id.as_deref() == Some(library_id))
            .cloned()
    }

    pub(crate) fn start(
        &self,
        library_dir: Option<&str>,
        runtime_dir: Option<&str>,
        library_id: Option<&str>,
        binary: Option<&Path>,
    ) -> Result<StartResult, ApiError> {
        let explicit_library = parse_optional_absolute_dir(library_dir, "library_dir")?;
        let explicit_runtime = parse_optional_absolute_dir(runtime_dir, "runtime_dir")?;
        let spec = library_id.map(str::trim).filter(|value| !value.is_empty());
        let records = match self.hub_records() {
            Ok(records) => records,
            Err(error) if spec.is_some() => return Err(error),
            Err(_) => Vec::new(),
        };
        let mut hub_record: Option<LibraryRecord> = None;
        let mut expected_library_id: Option<String> = None;
        let mut known_spec: Option<KnownCore> = None;
        if let Some(spec) = spec {
            if let Some(record) = hub_record_for_spec(&records, spec) {
                expected_library_id = Some(record.library_id.clone());
                hub_record = Some(record.clone());
            } else if let Some(known) = self.find_known_by_id(spec) {
                expected_library_id = known.library_id.clone().or_else(|| Some(spec.to_string()));
                known_spec = Some(known);
            } else {
                return Err(library_not_found(spec));
            }
        }
        if hub_record.is_none()
            && let Some(library) = &explicit_library
            && let Some(record) = hub_record_for_library(&records, library)
        {
            expected_library_id = Some(record.library_id.clone());
            hub_record = Some(record.clone());
        }
        if hub_record.is_none()
            && spec.is_none()
            && explicit_library.is_none()
            && let Some(runtime) = &explicit_runtime
            && let Some(record) = hub_record_for_runtime(&records, runtime)
        {
            expected_library_id = Some(record.library_id.clone());
            hub_record = Some(record.clone());
        }
        if let Some(record) = &hub_record {
            if let Some(library) = &explicit_library
                && !same_path(Path::new(&record.library_dir), library)
            {
                return Err(invalid_request(
                    "library_mismatch",
                    "library_dir",
                    format!(
                        "library `{}` is registered at {}; requested {}",
                        record.alias,
                        record.library_dir,
                        library.display()
                    ),
                )
                .with_detail("registered_library_dir", record.library_dir.clone())
                .with_detail("requested_library_dir", library.display().to_string()));
            }
            if let Some(runtime) = &explicit_runtime
                && !same_path(Path::new(&record.runtime_dir), runtime)
            {
                return Err(invalid_request(
                    "runtime_mismatch",
                    "runtime_dir",
                    format!(
                        "library `{}` is registered with runtime {}; requested {}",
                        record.alias,
                        record.runtime_dir,
                        runtime.display()
                    ),
                )
                .with_detail("registered_runtime_dir", record.runtime_dir.clone())
                .with_detail("runtime_dir", runtime.display().to_string()));
            }
        }
        let known_match = explicit_library
            .as_deref()
            .and_then(|library| self.find_known_by_library(library))
            .or(known_spec);
        if expected_library_id.is_none()
            && let Some(known) = &known_match
        {
            expected_library_id = known.library_id.clone();
        }
        let library_path = match (explicit_library, &hub_record) {
            (Some(library), _) => library,
            (None, Some(record)) => PathBuf::from(&record.library_dir),
            (None, None) => match &known_match {
                Some(known) if known.library_dir.is_some() => {
                    PathBuf::from(known.library_dir.clone().unwrap_or_default())
                }
                _ => match explicit_runtime
                    .as_ref()
                    .and_then(|runtime| probe_optional(runtime).ok().flatten())
                {
                    Some(info) if !info.library_path.trim().is_empty() => {
                        expected_library_id.get_or_insert_with(|| info.server.library_id.clone());
                        PathBuf::from(&info.library_path)
                    }
                    _ => {
                        return Err(invalid_request(
                            "missing_field",
                            "library_dir",
                            "library_dir is required",
                        ));
                    }
                },
            },
        };
        if !library_path.is_absolute() {
            return Err(invalid_request(
                "not_absolute",
                "library_dir",
                format!(
                    "library directory is not an absolute path: {}",
                    library_path.display()
                ),
            ));
        }
        let runtime = match explicit_runtime {
            Some(runtime) => runtime,
            None => match &hub_record {
                Some(record) => PathBuf::from(&record.runtime_dir),
                None => self.select_runtime_for_start(&library_path, None, known_match.as_ref())?,
            },
        };
        check_paths(&library_path, &runtime)?;
        let lock = self.lock_for(&runtime);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(info) = probe_optional(&runtime)? {
            if let Some(expected_id) = &expected_library_id
                && info.server.library_id != *expected_id
            {
                return Err(invalid_request(
                    "library_mismatch",
                    "library_id",
                    format!(
                        "running Core at {} serves library {}; requested {expected_id}",
                        runtime.display(),
                        info.server.library_id
                    ),
                )
                .with_detail("runtime_dir", runtime.display().to_string())
                .with_detail("served_library_id", info.server.library_id.clone())
                .with_detail("expected_library_id", expected_id.clone()));
            }
            if !info.library_path.trim().is_empty()
                && !same_path(Path::new(&info.library_path), &library_path)
            {
                return Err(invalid_request(
                    "library_mismatch",
                    "library_dir",
                    format!(
                        "running Core serves library {}; requested {}",
                        info.library_path,
                        library_path.display()
                    ),
                )
                .with_detail("runtime_dir", runtime.display().to_string())
                .with_detail("running_library_path", info.library_path.clone())
                .with_detail("requested_library_dir", library_path.display().to_string()));
            }
            self.observe(&runtime, &info, false);
            self.set_active(&runtime);
            return Ok(StartResult {
                library_dir: if info.library_path.trim().is_empty() {
                    library_path.display().to_string()
                } else {
                    info.library_path.clone()
                },
                runtime_dir: if info.runtime_dir.trim().is_empty() {
                    runtime.display().to_string()
                } else {
                    info.runtime_dir.clone()
                },
                server: info,
            });
        }
        let result = launch_core_at(&library_path, &runtime, self.binary(binary))?;
        if let Some(expected_id) = &expected_library_id
            && result.server.server.library_id != *expected_id
        {
            let error = invalid_request(
                "library_mismatch",
                "library_id",
                format!(
                    "started Core at {} serves library {}; expected {expected_id}",
                    runtime.display(),
                    result.server.server.library_id
                ),
            )
            .with_detail("runtime_dir", runtime.display().to_string())
            .with_detail("served_library_id", result.server.server.library_id.clone())
            .with_detail("expected_library_id", expected_id.clone());
            let _ = shutdown_core_at(&runtime);
            let _ = wait_endpoints_gone(&runtime, SHUTDOWN_TIMEOUT);
            self.mark_offline(&runtime, true);
            return Err(error);
        }
        self.observe(&runtime, &result.server, true);
        self.set_active(&runtime);
        Ok(result)
    }

    pub(crate) fn stop(
        &self,
        library_id: Option<&str>,
        runtime_dir: Option<&str>,
    ) -> Result<StopResult, ApiError> {
        let explicit_runtime = parse_optional_absolute_dir(runtime_dir, "runtime_dir")?;
        let records = self.hub_records().unwrap_or_default();
        let resolved = match (
            library_id.map(str::trim).filter(|value| !value.is_empty()),
            explicit_runtime,
        ) {
            (Some(spec), explicit) => {
                let mut resolved = self.resolve_library(spec)?;
                if let Some(runtime) = explicit {
                    resolved.runtime_dir = runtime;
                }
                resolved
            }
            (None, Some(runtime)) => self.resolved_from_runtime(&runtime, &records),
            (None, None) => {
                let runtime = self.active_runtime().ok_or_else(not_connected_error)?;
                self.resolved_from_runtime(&runtime, &records)
            }
        };
        let runtime = resolved.runtime_dir;
        let lock = self.lock_for(&runtime);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(info) = probe_optional(&runtime)? else {
            self.mark_offline(&runtime, true);
            return Ok(StopResult {
                runtime_dir: runtime.display().to_string(),
                stopped: true,
                already_stopped: true,
            });
        };
        if let Some(expected_id) = &resolved.library_id
            && info.server.library_id != *expected_id
        {
            return Err(invalid_request(
                "library_mismatch",
                "library_id",
                format!(
                    "running Core at {} serves library {}; refusing to stop for {expected_id}",
                    runtime.display(),
                    info.server.library_id
                ),
            )
            .with_detail("runtime_dir", runtime.display().to_string())
            .with_detail("served_library_id", info.server.library_id.clone())
            .with_detail("expected_library_id", expected_id.clone()));
        }
        if let Some(expected_dir) = &resolved.library_dir
            && !info.library_path.trim().is_empty()
            && !same_path(Path::new(expected_dir), Path::new(&info.library_path))
        {
            return Err(invalid_request(
                "library_mismatch",
                "library_dir",
                format!(
                    "running Core at {} serves library {}; refusing to stop for {expected_dir}",
                    runtime.display(),
                    info.library_path
                ),
            )
            .with_detail("runtime_dir", runtime.display().to_string())
            .with_detail("running_library_path", info.library_path.clone())
            .with_detail("expected_library_dir", expected_dir.clone()));
        }
        shutdown_core_at(&runtime)?;
        wait_endpoints_gone(&runtime, SHUTDOWN_TIMEOUT)?;
        self.mark_offline(&runtime, true);
        Ok(StopResult {
            runtime_dir: runtime.display().to_string(),
            stopped: true,
            already_stopped: false,
        })
    }

    pub(crate) fn restart(
        &self,
        library_dir: Option<&str>,
        runtime_dir: Option<&str>,
        library_id: Option<&str>,
        binary: Option<&Path>,
    ) -> Result<StartResult, ApiError> {
        let explicit_library = parse_optional_absolute_dir(library_dir, "library_dir")?;
        let explicit_runtime = parse_optional_absolute_dir(runtime_dir, "runtime_dir")?;
        let spec = library_id.map(str::trim).filter(|value| !value.is_empty());
        let records = match self.hub_records() {
            Ok(records) => records,
            Err(error) if spec.is_some() => return Err(error),
            Err(_) => Vec::new(),
        };
        let mut hub_record: Option<LibraryRecord> = None;
        let mut expected_library_id: Option<String> = None;
        let mut known_spec: Option<KnownCore> = None;
        if let Some(spec) = spec {
            if let Some(record) = hub_record_for_spec(&records, spec) {
                expected_library_id = Some(record.library_id.clone());
                hub_record = Some(record.clone());
            } else if let Some(known) = self.find_known_by_id(spec) {
                expected_library_id = known.library_id.clone().or_else(|| Some(spec.to_string()));
                known_spec = Some(known);
            } else {
                return Err(library_not_found(spec));
            }
        }
        if hub_record.is_none()
            && let Some(library) = &explicit_library
            && let Some(record) = hub_record_for_library(&records, library)
        {
            expected_library_id = Some(record.library_id.clone());
            hub_record = Some(record.clone());
        }
        if hub_record.is_none()
            && spec.is_none()
            && explicit_library.is_none()
            && let Some(runtime) = &explicit_runtime
            && let Some(record) = hub_record_for_runtime(&records, runtime)
        {
            expected_library_id = Some(record.library_id.clone());
            hub_record = Some(record.clone());
        }
        if let Some(record) = &hub_record {
            if let Some(library) = &explicit_library
                && !same_path(Path::new(&record.library_dir), library)
            {
                return Err(invalid_request(
                    "library_mismatch",
                    "library_dir",
                    format!(
                        "library `{}` is registered at {}; requested {}",
                        record.alias,
                        record.library_dir,
                        library.display()
                    ),
                ));
            }
            if let Some(runtime) = &explicit_runtime
                && !same_path(Path::new(&record.runtime_dir), runtime)
            {
                return Err(invalid_request(
                    "runtime_mismatch",
                    "runtime_dir",
                    format!(
                        "library `{}` is registered with runtime {}; requested {}",
                        record.alias,
                        record.runtime_dir,
                        runtime.display()
                    ),
                ));
            }
        }
        let known_match = explicit_library
            .as_deref()
            .and_then(|library| self.find_known_by_library(library))
            .or(known_spec);
        if expected_library_id.is_none()
            && let Some(known) = &known_match
        {
            expected_library_id = known.library_id.clone();
        }
        let runtime = match explicit_runtime {
            Some(runtime) => runtime,
            None => match &hub_record {
                Some(record) => PathBuf::from(&record.runtime_dir),
                None => match &known_match {
                    Some(known) => PathBuf::from(&known.runtime_dir),
                    None => match self.active_runtime() {
                        Some(active) => active,
                        None => resolve_start_runtime_dir(None)?,
                    },
                },
            },
        };
        let running = probe_optional(&runtime)?;
        let library_path = match (explicit_library, &hub_record) {
            (Some(library), _) => library,
            (None, Some(record)) => PathBuf::from(&record.library_dir),
            (None, None) => match &known_match {
                Some(known) if known.library_dir.is_some() => {
                    PathBuf::from(known.library_dir.clone().unwrap_or_default())
                }
                _ => match &running {
                    Some(info) if !info.library_path.trim().is_empty() => {
                        PathBuf::from(&info.library_path)
                    }
                    _ => {
                        return Err(invalid_request(
                            "missing_field",
                            "library_dir",
                            format!(
                                "no Core is running at {}; provide library_dir to restart",
                                runtime.display()
                            ),
                        )
                        .with_detail("runtime_dir", runtime.display().to_string()));
                    }
                },
            },
        };
        if !library_path.is_absolute() {
            return Err(invalid_request(
                "not_absolute",
                "library_dir",
                format!(
                    "library directory is not an absolute path: {}",
                    library_path.display()
                ),
            ));
        }
        check_paths(&library_path, &runtime)?;
        let lock = self.lock_for(&runtime);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let stopped = if let Some(info) = probe_optional(&runtime)? {
            if let Some(expected_id) = &expected_library_id
                && info.server.library_id != *expected_id
            {
                return Err(invalid_request(
                    "library_mismatch",
                    "library_id",
                    format!(
                        "running Core at {} serves library {}; requested {expected_id}",
                        runtime.display(),
                        info.server.library_id
                    ),
                ));
            }
            if !info.library_path.trim().is_empty()
                && !same_path(Path::new(&info.library_path), &library_path)
            {
                return Err(invalid_request(
                    "library_mismatch",
                    "library_dir",
                    format!(
                        "running Core serves library {}; requested {}",
                        info.library_path,
                        library_path.display()
                    ),
                )
                .with_detail("running_library_path", info.library_path.clone())
                .with_detail("requested_library_dir", library_path.display().to_string()));
            }
            shutdown_core_at(&runtime)?;
            wait_endpoints_gone(&runtime, SHUTDOWN_TIMEOUT)?;
            self.mark_offline(&runtime, false);
            std::thread::sleep(LOCK_RELEASE_DELAY);
            true
        } else {
            false
        };
        let binary = self.binary(binary);
        let mut launched = launch_core_at(&library_path, &runtime, binary);
        if stopped && result_error_reason(&launched) == Some("already_running") {
            std::thread::sleep(LOCK_RELEASE_RETRY_DELAY);
            launched = launch_core_at(&library_path, &runtime, binary);
        }
        let result = launched?;
        if let Some(expected_id) = &expected_library_id
            && result.server.server.library_id != *expected_id
        {
            let error = invalid_request(
                "library_mismatch",
                "library_id",
                format!(
                    "restarted Core at {} serves library {}; expected {expected_id}",
                    runtime.display(),
                    result.server.server.library_id
                ),
            )
            .with_detail("runtime_dir", runtime.display().to_string())
            .with_detail("served_library_id", result.server.server.library_id.clone())
            .with_detail("expected_library_id", expected_id.clone());
            let _ = shutdown_core_at(&runtime);
            let _ = wait_endpoints_gone(&runtime, SHUTDOWN_TIMEOUT);
            self.mark_offline(&runtime, true);
            return Err(error);
        }
        self.observe(&runtime, &result.server, true);
        self.set_active(&runtime);
        Ok(result)
    }

    pub(crate) fn stop_runtime_best_effort(&self, runtime: &Path) {
        let lock = self.lock_for(runtime);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(Some(_)) = probe_optional(runtime)
            && shutdown_core_at(runtime).is_ok()
        {
            let _ = wait_endpoints_gone(runtime, SHUTDOWN_TIMEOUT);
        }
        self.mark_offline(runtime, true);
    }
}
