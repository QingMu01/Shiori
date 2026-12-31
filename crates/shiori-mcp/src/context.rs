//! Per-request tool/resource execution context: either the single-library
//! adapter config or a selected library in workspace mode.

use std::path::Path;

use serde_json::Value;
use shiori_api::{ApiClient, ClientError};

use crate::core_client::{CoreConfig, CoreError};
use crate::workspace::{
    SelectedLibrary, WorkspaceConfig, library_offline_error, offline_error_from_client,
    session_retryable,
};

#[derive(Clone)]
pub(crate) struct CallContext {
    kind: CallKind,
}

#[derive(Clone)]
enum CallKind {
    Single(CoreConfig),
    Workspace {
        config: WorkspaceConfig,
        selected: Box<SelectedLibrary>,
    },
}

impl CallContext {
    pub(crate) fn single(config: CoreConfig) -> Self {
        Self {
            kind: CallKind::Single(config),
        }
    }

    pub(crate) fn workspace(config: WorkspaceConfig, selected: SelectedLibrary) -> Self {
        Self {
            kind: CallKind::Workspace {
                config,
                selected: Box::new(selected),
            },
        }
    }

    pub(crate) fn call_value(&self, method: &str, params: Value) -> Result<Value, CoreError> {
        self.call_value_with_key(method, params, None)
    }

    pub(crate) fn call_value_with_key(
        &self,
        method: &str,
        params: Value,
        idempotency_key: Option<&str>,
    ) -> Result<Value, CoreError> {
        match &self.kind {
            CallKind::Single(config) => config.call_value_with_key(method, params, idempotency_key),
            CallKind::Workspace { config, selected } => {
                workspace_call_value(config, selected, method, params, idempotency_key)
            }
        }
    }

    pub(crate) fn preview_uri(&self, preview_id: &str) -> String {
        match &self.kind {
            CallKind::Single(_) => format!("shiori://preview/{preview_id}"),
            CallKind::Workspace { selected, .. } => {
                format!("shiori://library/{}/preview/{preview_id}", selected.alias)
            }
        }
    }

    pub(crate) fn content_uri(
        &self,
        asset_id: &str,
        version_id: &str,
        role: &str,
        ordinal: u32,
    ) -> String {
        match &self.kind {
            CallKind::Single(_) => {
                if ordinal == 0 {
                    format!("shiori://content/{asset_id}/{version_id}/{role}")
                } else {
                    format!("shiori://content/{asset_id}/{version_id}/{role}/{ordinal}")
                }
            }
            CallKind::Workspace { selected, .. } => {
                if ordinal == 0 {
                    format!(
                        "shiori://library/{}/content/{asset_id}/{version_id}/{role}",
                        selected.alias
                    )
                } else {
                    format!(
                        "shiori://library/{}/content/{asset_id}/{version_id}/{role}/{ordinal}",
                        selected.alias
                    )
                }
            }
        }
    }
}

fn workspace_call_value(
    config: &WorkspaceConfig,
    selected: &SelectedLibrary,
    method: &str,
    params: Value,
    idempotency_key: Option<&str>,
) -> Result<Value, CoreError> {
    let runtime = Path::new(&selected.record.runtime_dir);
    for attempt in 0..2 {
        let mut client = if let Some(token) = config.cached_token(selected) {
            ApiClient::connect_data(runtime, token)
                .map_err(|error| CoreError::Api(offline_error_from_client(selected, &error)))?
        } else {
            config
                .acquire_verified_client(selected)
                .map_err(CoreError::Api)?
                .0
        };
        match client.call_value(method, params.clone(), idempotency_key) {
            Ok(value) => return Ok(value),
            Err(ClientError::Api(error)) if attempt == 0 && session_retryable(&error) => {
                config.invalidate_token(&selected.library_id);
            }
            Err(error) => return Err(CoreError::Api(offline_error_from_client(selected, &error))),
        }
    }
    Err(CoreError::Api(library_offline_error(
        &selected.alias,
        &selected.library_id,
        None,
    )))
}
