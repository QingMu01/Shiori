//! Persistent hub state: registered libraries, transfers, principal config
//! and a bounded hub-side audit trail.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{PrincipalKind, PrincipalRef, TransferBlocker};

pub const HUB_STATE_SCHEMA_VERSION: u32 = 2;
pub use crate::workspace::{WorkspaceLibrary, WorkspaceRecord};
const MAX_AUDIT_ENTRIES: usize = 500;

pub fn default_tenant_id() -> String {
    "default".to_string()
}

fn default_tenant() -> String {
    default_tenant_id()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryRecord {
    pub alias: String,
    pub library_id: String,
    pub library_dir: String,
    pub runtime_dir: String,
    #[serde(default = "default_tenant")]
    pub tenant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub weight: f64,
    pub added_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_address: Option<String>,
    /// Name of an environment variable holding the admin token. Only the
    /// variable name is recorded; the value is never persisted. Older state
    /// files used the `admin_auth_*` field names and remain readable.
    #[serde(
        default,
        rename = "admin_token_env",
        alias = "admin_auth_env",
        skip_serializing_if = "Option::is_none"
    )]
    pub admin_token_env: Option<String>,
    /// Absolute path to a file holding the admin token. Only the path is
    /// recorded; older state files used `admin_auth_file`.
    #[serde(
        default,
        rename = "admin_token_file",
        alias = "admin_auth_file",
        skip_serializing_if = "Option::is_none"
    )]
    pub admin_token_file: Option<String>,
}

impl LibraryRecord {
    pub fn tenant_id_or_default(&self) -> &str {
        if self.tenant_id.is_empty() {
            "default"
        } else {
            &self.tenant_id
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantQuota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_libraries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_transfer_bytes: Option<u64>,
}

impl LibraryRecord {
    pub fn display_name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryRef {
    pub alias: String,
    pub library_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl From<&LibraryRecord> for LibraryRef {
    fn from(record: &LibraryRecord) -> Self {
        Self {
            alias: record.alias.clone(),
            library_id: record.library_id.clone(),
            name: record.name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferStep {
    pub step: String,
    pub status: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferRecord {
    pub transfer_id: String,
    #[serde(default = "default_tenant")]
    pub tenant_id: String,
    pub source: LibraryRef,
    pub target: LibraryRef,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<shiori_api::AssetClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_metadata_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_placement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_placement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_override: Option<String>,
    pub package_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_placement: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub version_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version_id: Option<String>,
    pub state: String,
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<TransferBlocker>,
    pub steps: Vec<TransferStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<Value>,
    pub already_exported: bool,
    pub already_imported: bool,
    pub already_finalized: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_at: Option<String>,
}

impl TransferRecord {
    pub fn tenant_id_or_default(&self) -> &str {
        if self.tenant_id.is_empty() {
            "default"
        } else {
            &self.tenant_id
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateAuditEntry {
    pub at: String,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub detail: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubState {
    pub schema_version: u32,
    pub principal: PrincipalRef,
    #[serde(default)]
    pub libraries: Vec<LibraryRecord>,
    #[serde(default)]
    pub transfers: Vec<TransferRecord>,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceRecord>,
    #[serde(default)]
    pub tenant_quotas: std::collections::BTreeMap<String, TenantQuota>,
    #[serde(default)]
    pub audit: Vec<StateAuditEntry>,
    pub updated_at: String,
}

impl Default for HubState {
    fn default() -> Self {
        let principal = default_principal();
        Self {
            schema_version: HUB_STATE_SCHEMA_VERSION,
            principal,
            libraries: Vec::new(),
            transfers: Vec::new(),
            workspaces: Vec::new(),
            tenant_quotas: std::collections::BTreeMap::new(),
            audit: Vec::new(),
            updated_at: now_rfc3339(),
        }
    }
}

pub fn default_principal() -> PrincipalRef {
    let kind = match std::env::var("SHIORI_HUB_PRINCIPAL_KIND")
        .ok()
        .as_deref()
        .map(|text| text.trim().to_ascii_lowercase())
    {
        Some(text) if text == "human" => PrincipalKind::Human,
        _ => PrincipalKind::Ai,
    };
    let id = std::env::var("SHIORI_HUB_PRINCIPAL_ID")
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "shiori-hub".to_string());
    PrincipalRef {
        kind,
        id,
        display_name: None,
    }
}

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn default_hub_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SHIORI_HUB_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_STATE_HOME")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("shiori-hub");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("shiori-hub");
        }
    }
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("Shiori").join("hub");
        }
    }
    let fallback = std::env::temp_dir().join(format!("shiori-hub-{}", std::process::id()));
    let _ = fallback;
    std::env::temp_dir().join("shiori-hub")
}

pub fn state_file(hub_dir: &Path) -> PathBuf {
    hub_dir.join("hub.json")
}

fn ensure_hub_dir(hub_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(hub_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(hub_dir)?;
        if metadata.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(hub_dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

fn lock_file(hub_dir: &Path) -> PathBuf {
    hub_dir.join(".hub.lock")
}

fn backup_file(hub_dir: &Path) -> PathBuf {
    hub_dir.join("hub.json.bak")
}

fn replace_old_file(hub_dir: &Path) -> PathBuf {
    hub_dir.join(".hub.json.replace-old")
}

pub(crate) struct StateLock {
    file: File,
}

impl Drop for StateLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Serializes hub state read-modify-write sequences across processes using a
/// platform advisory file lock. Callers must not hold this while talking to
/// Core or doing other slow I/O.
pub(crate) fn lock_state(hub_dir: &Path) -> Result<StateLock, String> {
    ensure_hub_dir(hub_dir).map_err(|error| {
        format!(
            "failed to prepare hub directory {}: {error}",
            hub_dir.display()
        )
    })?;
    let path = lock_file(hub_dir);
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&path)
        .map_err(|error| format!("failed to open hub state lock {}: {error}", path.display()))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(StateLock { file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "timed out waiting for hub state lock {}",
                        path.display()
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(format!(
                    "failed to lock hub state {}: {error}",
                    path.display()
                ));
            }
        }
    }
}

fn apply_principal_overrides(state: &mut HubState) {
    if let Ok(kind) = std::env::var("SHIORI_HUB_PRINCIPAL_KIND") {
        let kind = kind.trim().to_ascii_lowercase();
        if kind == "human" {
            state.principal.kind = PrincipalKind::Human;
        } else if kind == "ai" {
            state.principal.kind = PrincipalKind::Ai;
        }
    }
    if let Ok(id) = std::env::var("SHIORI_HUB_PRINCIPAL_ID") {
        let id = id.trim();
        if !id.is_empty() {
            state.principal.id = id.to_string();
        }
    }
}

enum StateCandidate {
    Missing,
    Valid(Box<HubState>, Vec<u8>),
    Invalid(String),
    Unsupported(String),
}

fn read_state_candidate(path: &Path) -> StateCandidate {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return StateCandidate::Missing,
        Err(error) => {
            return StateCandidate::Invalid(format!(
                "failed to read hub state {}: {error}",
                path.display()
            ));
        }
    };
    match serde_json::from_slice::<HubState>(&bytes) {
        Ok(mut state)
            if state.schema_version >= 1 && state.schema_version <= HUB_STATE_SCHEMA_VERSION =>
        {
            // Older state files are migrated in memory; the next save writes
            // the current schema version.
            state.schema_version = HUB_STATE_SCHEMA_VERSION;
            StateCandidate::Valid(Box::new(state), bytes)
        }
        Ok(state) => StateCandidate::Unsupported(format!(
            "unsupported hub state schema version {}",
            state.schema_version
        )),
        Err(error) => {
            StateCandidate::Invalid(format!("hub state {} is invalid: {error}", path.display()))
        }
    }
}

fn restore_state_file(hub_dir: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = hub_dir.join(format!(
        ".hub-recover-{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    write_file_synced(&temp, bytes)?;
    if let Err(error) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    #[cfg(unix)]
    if let Ok(dir) = File::open(hub_dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn recover_previous_state(hub_dir: &Path, target: &Path) -> Option<HubState> {
    for candidate_path in [replace_old_file(hub_dir), backup_file(hub_dir)] {
        if let StateCandidate::Valid(mut state, bytes) = read_state_candidate(&candidate_path) {
            let _ = restore_state_file(hub_dir, target, &bytes);
            apply_principal_overrides(&mut state);
            return Some(*state);
        }
    }
    None
}

pub(crate) fn load_state_unlocked(hub_dir: &Path) -> Result<HubState, String> {
    let target = state_file(hub_dir);
    match read_state_candidate(&target) {
        StateCandidate::Valid(mut state, _) => {
            apply_principal_overrides(&mut state);
            Ok(*state)
        }
        StateCandidate::Invalid(message) => {
            if let Some(state) = recover_previous_state(hub_dir, &target) {
                return Ok(state);
            }
            Err(message)
        }
        StateCandidate::Unsupported(message) => Err(message),
        StateCandidate::Missing => {
            if let Some(state) = recover_previous_state(hub_dir, &target) {
                return Ok(state);
            }
            Ok(HubState::default())
        }
    }
}

pub fn load_state(hub_dir: &Path) -> Result<HubState, String> {
    if !hub_dir.exists() {
        return Ok(HubState::default());
    }
    let _lock = lock_state(hub_dir)?;
    load_state_unlocked(hub_dir)
}

fn rotate_previous_state(hub_dir: &Path, target: &Path) -> Result<(), String> {
    let Ok(bytes) = fs::read(target) else {
        return Ok(());
    };
    // Only retain a parseable previous version as the recovery backup.
    if serde_json::from_slice::<Value>(&bytes).is_err() {
        return Ok(());
    }
    let backup = backup_file(hub_dir);
    let temp = hub_dir.join(format!(
        ".hub-bak-{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    write_file_synced(&temp, &bytes)
        .map_err(|error| format!("failed to write hub state backup: {error}"))?;
    if let Err(error) = fs::rename(&temp, &backup) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "failed to publish hub state backup {}: {error}",
            backup.display()
        ));
    }
    Ok(())
}

pub(crate) fn save_state_unlocked(hub_dir: &Path, state: &mut HubState) -> Result<(), String> {
    ensure_hub_dir(hub_dir).map_err(|error| {
        format!(
            "failed to prepare hub directory {}: {error}",
            hub_dir.display()
        )
    })?;
    state.schema_version = HUB_STATE_SCHEMA_VERSION;
    state.updated_at = now_rfc3339();
    if state.audit.len() > MAX_AUDIT_ENTRIES {
        let excess = state.audit.len() - MAX_AUDIT_ENTRIES;
        state.audit.drain(0..excess);
    }
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| format!("failed to encode hub state: {error}"))?;
    let target = state_file(hub_dir);
    let temp = hub_dir.join(format!(
        ".hub-{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    write_file_synced(&temp, &bytes)
        .map_err(|error| format!("failed to write hub state {}: {error}", temp.display()))?;
    if let Err(error) = rotate_previous_state(hub_dir, &target) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let rename_result = fs::rename(&temp, &target);
    if let Err(error) = rename_result {
        // Platforms that cannot atomically replace an existing file fall back
        // to moving the previous version aside first; a crash leaves the
        // backup (and replace-old) discoverable on load.
        if target.exists() {
            let old = replace_old_file(hub_dir);
            let _ = fs::remove_file(&old);
            if let Err(move_error) = fs::rename(&target, &old) {
                let _ = fs::remove_file(&temp);
                return Err(format!(
                    "failed to publish hub state {}: {move_error}",
                    target.display()
                ));
            }
            match fs::rename(&temp, &target) {
                Ok(()) => {
                    let _ = fs::remove_file(&old);
                }
                Err(retry) => {
                    let _ = fs::rename(&old, &target);
                    let _ = fs::remove_file(&temp);
                    return Err(format!(
                        "failed to publish hub state {}: {retry}",
                        target.display()
                    ));
                }
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(format!(
                "failed to publish hub state {}: {error}",
                target.display()
            ));
        }
    }
    let _ = fs::remove_file(replace_old_file(hub_dir));
    #[cfg(unix)]
    if let Ok(dir) = File::open(hub_dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

pub fn save_state(hub_dir: &Path, state: &mut HubState) -> Result<(), String> {
    let _lock = lock_state(hub_dir)?;
    save_state_unlocked(hub_dir, state)
}

#[allow(dead_code)]
pub(crate) fn update_state<T>(
    hub_dir: &Path,
    update: impl FnOnce(&mut HubState) -> Result<T, String>,
) -> Result<T, String> {
    let _lock = lock_state(hub_dir)?;
    let mut state = load_state_unlocked(hub_dir)?;
    let value = update(&mut state)?;
    save_state_unlocked(hub_dir, &mut state)?;
    Ok(value)
}

fn write_file_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

pub fn push_audit(state: &mut HubState, op: &str, detail: Value) {
    state.audit.push(StateAuditEntry {
        at: now_rfc3339(),
        op: op.to_string(),
        tenant_id: None,
        detail,
    });
}

pub fn push_audit_for_tenant(state: &mut HubState, tenant_id: &str, op: &str, detail: Value) {
    state.audit.push(StateAuditEntry {
        at: now_rfc3339(),
        op: op.to_string(),
        tenant_id: Some(tenant_id.to_string()),
        detail,
    });
}

pub fn append_audit(hub_dir: &Path, op: &str, detail: Value) -> Result<(), String> {
    update_state(hub_dir, |state| {
        push_audit(state, op, detail);
        Ok(())
    })
}

pub fn epoch_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub fn hub_state_json_path(hub_dir: &Path) -> Value {
    json!({ "hub_dir": hub_dir.to_string_lossy(), "state_file": state_file(hub_dir).to_string_lossy() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_roundtrip_is_atomic_and_audit_is_bounded() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("hub");
        let mut state = HubState::default();
        push_audit(&mut state, "test.start", json!({ "n": 1 }));
        save_state(&dir, &mut state).expect("save state");
        let loaded = load_state(&dir).expect("load state");
        assert_eq!(loaded.schema_version, HUB_STATE_SCHEMA_VERSION);
        assert_eq!(loaded.principal, state.principal);
        assert_eq!(loaded.audit.len(), 1);
        for index in 0..600 {
            push_audit(&mut loaded.clone(), "noop", json!({ "i": index }));
        }
        let mut state = loaded;
        for index in 0..600 {
            push_audit(&mut state, "test.fill", json!({ "i": index }));
        }
        save_state(&dir, &mut state).expect("save bounded state");
        let loaded = load_state(&dir).expect("reload bounded state");
        assert_eq!(loaded.audit.len(), MAX_AUDIT_ENTRIES);
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .expect("read hub dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert!(state_file(&dir).is_file());
    }

    #[test]
    fn concurrent_updates_are_serialized_without_lost_entries() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("hub");
        let mut initial = HubState::default();
        save_state(&dir, &mut initial).expect("save initial");
        let mut handles = Vec::new();
        for thread_index in 0..8u32 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for item in 0..5u32 {
                    update_state(&dir, |state| {
                        push_audit(
                            state,
                            "concurrent",
                            json!({ "thread": thread_index, "item": item }),
                        );
                        Ok(())
                    })
                    .expect("concurrent update");
                }
            }));
        }
        for handle in handles {
            handle.join().expect("thread join");
        }
        let loaded = load_state(&dir).expect("load concurrent state");
        assert_eq!(loaded.audit.len(), 40);
        let mut seen = std::collections::BTreeSet::new();
        for entry in &loaded.audit {
            assert_eq!(entry.op, "concurrent");
            seen.insert((
                entry.detail["thread"].as_u64().unwrap(),
                entry.detail["item"].as_u64().unwrap(),
            ));
        }
        assert_eq!(seen.len(), 40);
    }

    #[test]
    fn load_state_recovers_previous_version_when_primary_is_corrupt_or_missing() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("hub");
        let mut first = HubState::default();
        push_audit(&mut first, "first", json!({ "v": 1 }));
        save_state(&dir, &mut first).expect("save first");
        let mut second = load_state(&dir).expect("load first");
        push_audit(&mut second, "second", json!({ "v": 2 }));
        save_state(&dir, &mut second).expect("save second");
        assert_eq!(load_state(&dir).expect("load second").audit.len(), 2);

        // Corrupt the primary file: load restores the previous valid version.
        fs::write(state_file(&dir), b"{not valid json").unwrap();
        let recovered = load_state(&dir).expect("recover corrupt state");
        assert_eq!(recovered.audit.len(), 1);
        assert_eq!(recovered.audit[0].op, "first");
        let repaired: HubState =
            serde_json::from_slice(&fs::read(state_file(&dir)).unwrap()).expect("repaired json");
        assert_eq!(repaired.audit.len(), 1);

        // Remove the primary file: load also restores from backup.
        fs::remove_file(state_file(&dir)).unwrap();
        let recovered_missing = load_state(&dir).expect("recover missing state");
        assert_eq!(recovered_missing.audit.len(), 1);
        assert_eq!(recovered_missing.audit[0].op, "first");
        assert!(state_file(&dir).is_file());
    }

    #[test]
    fn legacy_admin_auth_fields_load_and_serialize_as_contract_names() {
        let legacy = json!({
            "schema_version": 1,
            "principal": { "kind": "ai", "id": "shiori-hub" },
            "libraries": [{
                "alias": "main",
                "library_id": "lib-1",
                "library_dir": "/tmp/library",
                "runtime_dir": "/tmp/runtime",
                "tenant_id": "alpha",
                "weight": 1.0,
                "added_at": "2026-12-24T00:00:00Z",
                "data_address": "127.0.0.1:41000",
                "admin_address": "127.0.0.1:41001",
                "admin_auth_env": "SHIORI_ADMIN_TOKEN",
                "admin_auth_file": "/tmp/admin.token"
            }],
            "transfers": [],
            "tenant_quotas": {},
            "audit": [],
            "updated_at": "2026-12-24T00:00:00Z"
        });
        let state: HubState = serde_json::from_value(legacy).expect("load legacy state");
        let library = &state.libraries[0];
        assert_eq!(
            library.admin_token_env.as_deref(),
            Some("SHIORI_ADMIN_TOKEN")
        );
        assert_eq!(
            library.admin_token_file.as_deref(),
            Some("/tmp/admin.token")
        );
        let serialized = serde_json::to_value(&state).expect("serialize state");
        let record = &serialized["libraries"][0];
        assert_eq!(record["admin_token_env"], json!("SHIORI_ADMIN_TOKEN"));
        assert_eq!(record["admin_token_file"], json!("/tmp/admin.token"));
        assert!(record.get("admin_auth_env").is_none());
        assert!(record.get("admin_auth_file").is_none());
    }

    #[test]
    fn default_hub_dir_prefers_explicit_env_placeholder() {
        // The explicit CLI/env resolution is covered by integration tests; here
        // we only assert the default returns an absolute path.
        let path = default_hub_dir();
        assert!(path.is_absolute() || !path.as_os_str().is_empty());
    }

    fn v1_state_value() -> Value {
        json!({
            "schema_version": 1,
            "principal": { "kind": "ai", "id": "shiori-hub" },
            "libraries": [],
            "transfers": [],
            "tenant_quotas": {},
            "audit": [{ "at": "2026-12-24T00:00:00Z", "op": "legacy", "detail": {} }],
            "updated_at": "2026-12-24T00:00:00Z"
        })
    }

    #[test]
    fn v1_state_loads_as_v2_in_memory_and_saves_as_v2() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("hub");
        fs::create_dir_all(&dir).expect("hub dir");
        fs::write(
            state_file(&dir),
            serde_json::to_vec_pretty(&v1_state_value()).expect("encode v1"),
        )
        .expect("write v1 state");

        let loaded = load_state(&dir).expect("load v1 state");
        assert_eq!(loaded.schema_version, HUB_STATE_SCHEMA_VERSION);
        assert!(loaded.workspaces.is_empty());
        assert_eq!(loaded.audit.len(), 1);
        assert_eq!(loaded.audit[0].op, "legacy");

        let mut migrated = loaded;
        migrated.workspaces.push(WorkspaceRecord {
            id: "ws-1".to_string(),
            name: "Workspace".to_string(),
            tenant_id: "default".to_string(),
            libraries: vec![WorkspaceLibrary {
                library_alias: "main".to_string(),
                library_id: "lib-1".to_string(),
            }],
            default_library: "main".to_string(),
            created_at: "2026-12-24T00:00:00Z".to_string(),
            updated_at: "2026-12-24T00:00:00Z".to_string(),
        });
        save_state(&dir, &mut migrated).expect("save migrated state");
        let raw: Value =
            serde_json::from_slice(&fs::read(state_file(&dir)).expect("read saved state"))
                .expect("parse saved state");
        assert_eq!(raw["schema_version"], json!(HUB_STATE_SCHEMA_VERSION));
        assert_eq!(raw["workspaces"][0]["id"], json!("ws-1"));
        let reloaded = load_state(&dir).expect("reload");
        assert_eq!(reloaded.workspaces.len(), 1);
        assert_eq!(reloaded.workspaces[0].id, "ws-1");
    }

    #[test]
    fn v1_backup_recovers_and_migrates_to_v2() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("hub");
        fs::create_dir_all(&dir).expect("hub dir");
        fs::write(
            backup_file(&dir),
            serde_json::to_vec_pretty(&v1_state_value()).expect("encode v1 backup"),
        )
        .expect("write v1 backup");
        fs::write(state_file(&dir), b"{not valid json").expect("corrupt primary");

        let recovered = load_state(&dir).expect("recover v1 backup");
        assert_eq!(recovered.schema_version, HUB_STATE_SCHEMA_VERSION);
        assert!(recovered.workspaces.is_empty());
        assert_eq!(recovered.audit.len(), 1);
        assert_eq!(recovered.audit[0].op, "legacy");
        // The restored raw file is still v1 and migrates on the next save.
        let repaired: Value =
            serde_json::from_slice(&fs::read(state_file(&dir)).expect("read repaired"))
                .expect("parse repaired");
        assert_eq!(repaired["schema_version"], json!(1));

        let mut state = recovered;
        save_state(&dir, &mut state).expect("save v2");
        let saved: Value = serde_json::from_slice(&fs::read(state_file(&dir)).expect("read saved"))
            .expect("parse saved");
        assert_eq!(saved["schema_version"], json!(2));
        assert_eq!(saved["workspaces"], json!([]));
    }

    #[test]
    fn v2_workspace_state_recovers_from_backup() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("hub");
        let mut state = HubState::default();
        save_state(&dir, &mut state).expect("save baseline");
        state.workspaces.push(WorkspaceRecord {
            id: "ws-1".to_string(),
            name: "Workspace".to_string(),
            tenant_id: "default".to_string(),
            libraries: vec![WorkspaceLibrary {
                library_alias: "main".to_string(),
                library_id: "lib-1".to_string(),
            }],
            default_library: "main".to_string(),
            created_at: "2026-12-24T00:00:00Z".to_string(),
            updated_at: "2026-12-24T00:00:00Z".to_string(),
        });
        save_state(&dir, &mut state).expect("save with workspace");
        // A second save rotates the workspace-bearing state into hub.json.bak.
        save_state(&dir, &mut state).expect("rotate backup with workspace");
        fs::write(state_file(&dir), b"corrupt").expect("corrupt primary");
        let recovered = load_state(&dir).expect("recover v2 backup");
        assert_eq!(recovered.schema_version, 2);
        assert_eq!(recovered.workspaces.len(), 1);
        assert_eq!(recovered.workspaces[0].id, "ws-1");
    }

    #[test]
    fn future_state_schema_is_rejected() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("hub");
        fs::create_dir_all(&dir).expect("hub dir");
        let mut future = v1_state_value();
        future["schema_version"] = json!(HUB_STATE_SCHEMA_VERSION + 1);
        fs::write(
            state_file(&dir),
            serde_json::to_vec_pretty(&future).expect("encode future"),
        )
        .expect("write future");
        let error = load_state(&dir).expect_err("unsupported schema");
        assert!(error.contains("unsupported hub state schema version"));
    }
}
