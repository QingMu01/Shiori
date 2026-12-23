//! Library registration, identity probing and alias/ID resolution.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{ApiClient, ServerInfo};

use crate::Hub;
use crate::error::HubError;
use crate::session::{canonical_or_self, probe_admin, verify_admin_info};
use crate::state::{HubState, LibraryRecord, LibraryRef, now_rfc3339, push_audit};

pub const MAX_ALIAS_CHARS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryProbeResult {
    pub alias: String,
    pub library_id: String,
    pub online: bool,
    pub library_path: String,
    pub runtime_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches_registration: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryAddResult {
    pub library: LibraryRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryListResult {
    pub libraries: Vec<LibraryRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRemoveResult {
    pub alias: String,
    pub library_id: String,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryProbeListResult {
    pub libraries: Vec<LibraryProbeResult>,
}

fn invalid_alias(alias: &str) -> HubError {
    HubError::new(
        "invalid_request",
        "alias must be 1-64 characters of A-Za-z0-9._-",
    )
    .with_detail("field", "alias")
    .with_detail("reason", "invalid_alias")
    .with_detail("alias", alias)
}

pub fn validate_alias(alias: &str) -> Result<String, HubError> {
    let valid = !alias.is_empty()
        && alias.chars().count() <= MAX_ALIAS_CHARS
        && alias
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if !valid {
        return Err(invalid_alias(alias));
    }
    Ok(alias.to_string())
}

fn absolute_dir(raw: &str, field: &str) -> Result<PathBuf, HubError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            HubError::new("invalid_request", format!("{field} must not be empty"))
                .with_detail("field", field)
                .with_detail("reason", "invalid_value"),
        );
    }
    let path = PathBuf::from(trimmed);
    let absolute = std::path::absolute(&path).map_err(|error| {
        HubError::new(
            "invalid_request",
            format!("failed to resolve {field}: {error}"),
        )
        .with_detail("field", field)
    })?;
    let meta = fs::metadata(&absolute).map_err(|error| {
        HubError::new(
            "invalid_request",
            format!("{field} {} is not accessible: {error}", absolute.display()),
        )
        .with_detail("field", field)
        .with_detail("reason", "path_not_accessible")
    })?;
    if !meta.is_dir() {
        return Err(HubError::new(
            "invalid_request",
            format!("{field} {} is not a directory", absolute.display()),
        )
        .with_detail("field", field)
        .with_detail("reason", "not_directory"));
    }
    Ok(canonical_or_self(&absolute))
}

impl Hub {
    pub fn library_add(
        &self,
        alias: &str,
        library_dir: &str,
        runtime_dir: &str,
        name: Option<String>,
        weight: Option<f64>,
    ) -> Result<LibraryAddResult, HubError> {
        let alias = validate_alias(alias)?;
        let library_dir = absolute_dir(library_dir, "library_dir")?;
        let runtime_dir = absolute_dir(runtime_dir, "runtime_dir")?;
        let weight = weight.unwrap_or(1.0);
        if !weight.is_finite() || weight <= 0.0 || weight > 1000.0 {
            return Err(HubError::new(
                "invalid_request",
                "weight must be a finite number in (0, 1000]",
            )
            .with_detail("field", "weight")
            .with_detail("reason", "invalid_value"));
        }
        if let Some(name) = &name
            && (name.trim().is_empty() || name.chars().count() > 200)
        {
            return Err(
                HubError::new("invalid_request", "name must be 1-200 characters")
                    .with_detail("field", "name")
                    .with_detail("reason", "invalid_value"),
            );
        }
        // Probe the Core admin endpoint; the hub never opens the library DB.
        let mut client = ApiClient::connect_admin(&runtime_dir).map_err(|error| {
            HubError::new(
                "library_offline",
                format!(
                    "failed to connect to Core at {}: {error}",
                    runtime_dir.display()
                ),
            )
            .with_detail("runtime_dir", runtime_dir.to_string_lossy().into_owned())
        })?;
        let info = client.admin_server_info().map_err(|error| {
            HubError::new(
                "library_offline",
                format!("failed to query Core at {}: {error}", runtime_dir.display()),
            )
            .with_detail("runtime_dir", runtime_dir.to_string_lossy().into_owned())
        })?;
        let actual_library = canonical_or_self(Path::new(&info.library_path));
        if actual_library != library_dir {
            return Err(HubError::new(
                "library_mismatch",
                format!(
                    "Core serves library {} but {} was requested",
                    info.library_path,
                    library_dir.display()
                ),
            )
            .with_detail(
                "expected_library_dir",
                library_dir.to_string_lossy().into_owned(),
            )
            .with_detail("served_library_dir", info.library_path));
        }
        let actual_runtime = canonical_or_self(Path::new(&info.runtime_dir));
        if actual_runtime != runtime_dir {
            return Err(HubError::new(
                "library_mismatch",
                format!(
                    "Core runtime path {} does not match {}",
                    info.runtime_dir,
                    runtime_dir.display()
                ),
            )
            .with_detail(
                "expected_runtime_dir",
                runtime_dir.to_string_lossy().into_owned(),
            )
            .with_detail("served_runtime_dir", info.runtime_dir));
        }
        let record = LibraryRecord {
            alias: alias.clone(),
            library_id: info.server.library_id.clone(),
            library_dir: library_dir.to_string_lossy().into_owned(),
            runtime_dir: runtime_dir.to_string_lossy().into_owned(),
            name,
            weight,
            added_at: now_rfc3339(),
        };
        verify_admin_info(&record, &info)?;
        let stored = self.update_state(|state| {
            if let Some(existing) = state.libraries.iter().find(|lib| lib.alias == alias) {
                return Err(HubError::new(
                    "conflict",
                    format!("library alias `{alias}` already exists"),
                )
                .with_detail("reason", "alias_exists")
                .with_detail("alias", alias)
                .with_detail("existing_library_id", existing.library_id.clone()));
            }
            if let Some(existing) = state
                .libraries
                .iter()
                .find(|lib| lib.library_id == record.library_id)
            {
                return Err(HubError::new(
                    "conflict",
                    format!(
                        "library {} is already registered as `{}`",
                        record.library_id, existing.alias
                    ),
                )
                .with_detail("reason", "library_id_exists")
                .with_detail("alias", existing.alias.clone())
                .with_detail("library_id", record.library_id.clone()));
            }
            state.libraries.push(record.clone());
            push_audit(
                state,
                "library.add",
                json!({
                    "alias": record.alias,
                    "library_id": record.library_id,
                    "library_dir": record.library_dir,
                    "runtime_dir": record.runtime_dir,
                    "weight": record.weight,
                }),
            );
            Ok(record.clone())
        })?;
        Ok(LibraryAddResult { library: stored })
    }

    pub fn library_list(&self) -> Result<LibraryListResult, HubError> {
        let state = self.load_state()?;
        Ok(LibraryListResult {
            libraries: state.libraries,
        })
    }

    pub fn library_remove(&self, spec: &str) -> Result<LibraryRemoveResult, HubError> {
        self.update_state(|state| {
            let index = find_library_index(state, spec)?;
            let removed = state.libraries.remove(index);
            push_audit(
                state,
                "library.remove",
                json!({
                    "alias": removed.alias,
                    "library_id": removed.library_id,
                }),
            );
            Ok(LibraryRemoveResult {
                alias: removed.alias,
                library_id: removed.library_id,
                removed: true,
            })
        })
    }

    pub fn library_probe(&self, alias: Option<&str>) -> Result<LibraryProbeListResult, HubError> {
        let state = self.load_state()?;
        let targets: Vec<LibraryRecord> = match alias {
            Some(spec) => vec![resolve_library(&state, spec)?.clone()],
            None => state.libraries.clone(),
        };
        let mut results = Vec::with_capacity(targets.len());
        for record in targets {
            results.push(probe_library_record(&record));
        }
        Ok(LibraryProbeListResult { libraries: results })
    }
}

pub fn find_library_index(state: &HubState, spec: &str) -> Result<usize, HubError> {
    if let Some(index) = state.libraries.iter().position(|lib| lib.alias == spec) {
        return Ok(index);
    }
    if let Some(index) = state
        .libraries
        .iter()
        .position(|lib| lib.library_id == spec)
    {
        return Ok(index);
    }
    Err(HubError::new(
        "unknown_library",
        format!("library `{spec}` is not registered"),
    )
    .with_detail("library", spec)
    .with_detail(
        "available",
        state
            .libraries
            .iter()
            .map(|lib| lib.alias.clone())
            .collect::<Vec<_>>(),
    ))
}

pub fn resolve_library<'a>(state: &'a HubState, spec: &str) -> Result<&'a LibraryRecord, HubError> {
    find_library_index(state, spec).map(|index| &state.libraries[index])
}

pub fn library_ref(record: &LibraryRecord) -> LibraryRef {
    LibraryRef::from(record)
}

pub fn probe_library_record(record: &LibraryRecord) -> LibraryProbeResult {
    match probe_admin(record) {
        Ok((_client, info)) => {
            let matches = verify_admin_info(record, &info).is_ok();
            LibraryProbeResult {
                alias: record.alias.clone(),
                library_id: record.library_id.clone(),
                online: true,
                library_path: info.library_path.clone(),
                runtime_dir: info.runtime_dir.clone(),
                served_library_id: Some(info.server.library_id.clone()),
                schema_version: Some(info.server.library_schema_version),
                server: Some(info.server.clone()),
                matches_registration: Some(matches),
                error_code: (!matches).then(|| "library_mismatch".to_string()),
                error: (!matches).then(|| "core identity does not match registration".to_string()),
            }
        }
        Err(error) => LibraryProbeResult {
            alias: record.alias.clone(),
            library_id: record.library_id.clone(),
            online: false,
            library_path: record.library_dir.clone(),
            runtime_dir: record.runtime_dir.clone(),
            served_library_id: None,
            schema_version: None,
            server: None,
            matches_registration: None,
            error_code: Some(error.code.clone()),
            error: Some(error.message.clone()),
        },
    }
}

pub fn parse_library_refs(record: &LibraryRecord) -> Value {
    json!(LibraryRef::from(record))
}
