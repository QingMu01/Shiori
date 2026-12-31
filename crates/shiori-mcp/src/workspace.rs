//! Read-only workspace mode (docs/contracts/mcp.md §1.5, §3, §6.6).
//!
//! A workspace is a hub-side list of registered libraries plus a default
//! library. The adapter never keeps a second source of truth: every request
//! reloads hub state, resolves the selected member, and opens only local
//! data-channel read-only sessions for individual libraries (no admin channel
//! and no admin token).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};
use shiori_api::{ApiClient, ApiError, ClientError, ErrorCode, OpenSessionParams, PrincipalRef};
use shiori_hub::state::default_tenant_id;
use shiori_hub::workspace::validate_workspace_id;
use shiori_hub::{Hub, HubError, LibraryRecord, WorkspaceRecord};

use crate::core_launch;
use crate::tools::{ToolOutput, text_block};

pub(crate) const DATA_ONLY_UNSUPPORTED: &str = "data_only_unsupported";

#[derive(Clone)]
pub(crate) struct WorkspaceConfig {
    inner: Arc<WorkspaceInner>,
}

struct WorkspaceInner {
    hub_dir: PathBuf,
    workspace_id: String,
    identity: OpenSessionParams,
    sessions: Mutex<SessionCache>,
}

#[derive(Default)]
struct SessionCache {
    /// Keyed by `library_id\0runtime_dir` so a runtime change never reuses an
    /// old session token.
    tokens: HashMap<String, CachedToken>,
    ever_connected: HashSet<String>,
}

#[derive(Clone)]
struct CachedToken {
    library_id: String,
    token: String,
}

fn session_key(library_id: &str, runtime_dir: &str) -> String {
    format!("{library_id}\0{runtime_dir}")
}

impl WorkspaceConfig {
    /// Builds and validates a workspace config. Startup failures are config
    /// errors (exit code 2); the returned message is generic and never includes
    /// hub/library paths, tokens or other tenants' data.
    pub(crate) fn new(
        hub_dir: PathBuf,
        workspace_id: String,
        identity: OpenSessionParams,
    ) -> Result<Self, String> {
        validate_workspace_id(&workspace_id)
            .map_err(|_| "workspace configuration is invalid".to_string())?;
        let config = Self {
            inner: Arc::new(WorkspaceInner {
                hub_dir,
                workspace_id,
                identity,
                sessions: Mutex::new(SessionCache::default()),
            }),
        };
        config
            .load_snapshot()
            .map_err(|_| "workspace is unavailable".to_string())?;
        Ok(config)
    }

    pub(crate) fn hub_dir(&self) -> &Path {
        &self.inner.hub_dir
    }

    pub(crate) fn workspace_id(&self) -> &str {
        &self.inner.workspace_id
    }

    pub(crate) fn principal(&self) -> &PrincipalRef {
        &self.inner.identity.principal
    }

    /// Reloads hub state and resolves the current workspace definition.
    pub(crate) fn load_snapshot(&self) -> Result<WorkspaceSnapshot, ApiError> {
        let hub = Hub::new(&self.inner.hub_dir);
        let state = hub.load_state().map_err(|_| internal_error())?;
        let tenant = default_tenant_id();
        let workspace = state
            .workspaces
            .into_iter()
            .find(|workspace| {
                workspace.tenant_id_or_default() == tenant
                    && workspace.id == self.inner.workspace_id
            })
            .ok_or_else(workspace_not_found_error)?;
        validate_workspace_record(&workspace, &tenant)?;
        let tenant_libraries = state
            .libraries
            .into_iter()
            .filter(|library| library.tenant_id_or_default() == tenant)
            .collect();
        Ok(WorkspaceSnapshot {
            workspace,
            tenant_libraries,
        })
    }

    pub(crate) fn validate_runtime(&self) -> Result<(), ApiError> {
        self.load_snapshot().map(|_| ())
    }

    /// Ensures a verified read-only data session exists for the selected
    /// library, starting its local Core on first use when needed.
    pub(crate) fn ensure_session(&self, selected: &SelectedLibrary) -> Result<(), ApiError> {
        self.acquire_session(selected).map(|_| ())
    }

    pub(crate) fn cached_token(&self, selected: &SelectedLibrary) -> Option<String> {
        let key = session_key(&selected.library_id, &selected.record.runtime_dir);
        let cache = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.tokens.get(&key).map(|entry| entry.token.clone())
    }

    pub(crate) fn invalidate_token(&self, library_id: &str) {
        let mut cache = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache
            .tokens
            .retain(|_, entry| entry.library_id != library_id);
    }

    fn is_ever_connected(&self, key: &str) -> bool {
        let cache = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.ever_connected.contains(key)
    }

    fn mark_connected(&self, key: &str) {
        let mut cache = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.ever_connected.insert(key.to_string());
    }

    fn cache_token(&self, selected: &SelectedLibrary, key: &str, token: &str) {
        let mut cache = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.tokens.insert(
            key.to_string(),
            CachedToken {
                library_id: selected.library_id.clone(),
                token: token.to_string(),
            },
        );
        cache.ever_connected.insert(key.to_string());
    }

    fn acquire_session(&self, selected: &SelectedLibrary) -> Result<(ApiClient, String), ApiError> {
        self.acquire_verified_client(selected)
    }

    /// Public crate entry used by the request context to (re)open/verify a
    /// session after a revocable session rejection.
    pub(crate) fn acquire_verified_client(
        &self,
        selected: &SelectedLibrary,
    ) -> Result<(ApiClient, String), ApiError> {
        if selected.record.data_address.is_some() || selected.record.admin_address.is_some() {
            return Err(data_only_unsupported_error(
                &selected.alias,
                &selected.library_id,
            ));
        }
        let key = session_key(&selected.library_id, &selected.record.runtime_dir);
        if let Some(token) = self.cached_token(selected) {
            match self.verify_token(selected, &token) {
                Ok(client) => {
                    self.mark_connected(&key);
                    return Ok((client, token));
                }
                Err(VerifyFailure::RetryableSession) => {
                    self.invalidate_token(&selected.library_id);
                }
                Err(VerifyFailure::Offline(error)) => {
                    self.invalidate_token(&selected.library_id);
                    if self.is_ever_connected(&key) {
                        return Err(error);
                    }
                }
                Err(VerifyFailure::Fatal(error)) => {
                    self.invalidate_token(&selected.library_id);
                    return Err(error);
                }
            }
        }
        self.open_fresh_with_ensure(selected, &key)
    }

    fn open_fresh_with_ensure(
        &self,
        selected: &SelectedLibrary,
        key: &str,
    ) -> Result<(ApiClient, String), ApiError> {
        match self.open_fresh(selected) {
            Ok((client, token)) => {
                self.cache_token(selected, key, &token);
                return Ok((client, token));
            }
            Err(OpenFailure::Fatal(error)) => return Err(error),
            Err(OpenFailure::Connect(outcome)) => {
                if has_tcp_descriptor(selected) {
                    return Err(data_only_unsupported_error(
                        &selected.alias,
                        &selected.library_id,
                    ));
                }
                if self.is_ever_connected(key) {
                    return Err(library_offline_error(
                        &selected.alias,
                        &selected.library_id,
                        outcome.as_deref(),
                    ));
                }
            }
        }
        self.ensure_local_core_and_open(selected, key)
    }

    fn open_fresh(&self, selected: &SelectedLibrary) -> Result<(ApiClient, String), OpenFailure> {
        let runtime = Path::new(&selected.record.runtime_dir);
        let mut public = ApiClient::connect_data_public(runtime)
            .map_err(|error| OpenFailure::Connect(Some(connect_outcome(&error).to_string())))?;
        let issued = public
            .session_open(&self.inner.identity)
            .map_err(|error| match error {
                ClientError::Api(error) => OpenFailure::Fatal(error),
                other => OpenFailure::Connect(Some(connect_outcome(&other).to_string())),
            })?;
        if issued.session.scope.library_id != selected.library_id {
            return Err(OpenFailure::Fatal(library_mismatch_error(
                &selected.alias,
                &selected.library_id,
            )));
        }
        let mut data = ApiClient::connect_data(runtime, issued.token.clone())
            .map_err(|error| OpenFailure::Connect(Some(connect_outcome(&error).to_string())))?;
        match self.verify_identity(selected, &mut data) {
            Ok(()) => Ok((data, issued.token)),
            Err(VerifyFailure::RetryableSession) => Err(OpenFailure::Fatal(
                library_mismatch_error(&selected.alias, &selected.library_id),
            )),
            Err(VerifyFailure::Offline(error)) | Err(VerifyFailure::Fatal(error)) => {
                Err(OpenFailure::Fatal(error))
            }
        }
    }

    fn ensure_local_core_and_open(
        &self,
        selected: &SelectedLibrary,
        key: &str,
    ) -> Result<(ApiClient, String), ApiError> {
        let binary = core_launch::core_binary()
            .map_err(|_| library_offline_error(&selected.alias, &selected.library_id, None))?;
        let runtime = Path::new(&selected.record.runtime_dir);
        core_launch::ensure_runtime_dir(runtime)
            .map_err(|_| library_offline_error(&selected.alias, &selected.library_id, None))?;
        let log_path = runtime.join("core.log");
        let log_file = core_launch::open_log(&log_path)
            .map_err(|_| library_offline_error(&selected.alias, &selected.library_id, None))?;
        let log_stdout = log_file
            .try_clone()
            .map_err(|_| library_offline_error(&selected.alias, &selected.library_id, None))?;
        let mut command = Command::new(&binary);
        command
            .arg("--library")
            .arg(&selected.record.library_dir)
            .arg("--runtime-dir")
            .arg(runtime)
            .env_remove("SHIORI_SESSION_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_stdout))
            .stderr(Stdio::from(log_file));
        core_launch::configure_detached(&mut command);
        let mut child = Some(
            core_launch::spawn_detached_child(&mut command)
                .map_err(|_| library_offline_error(&selected.alias, &selected.library_id, None))?,
        );
        let deadline = Instant::now() + core_launch::START_TIMEOUT;
        loop {
            if let Some(process) = child.as_mut() {
                match process.try_wait() {
                    Ok(Some(status)) => {
                        child = None;
                        if status.code() != Some(3) {
                            return Err(library_offline_error(
                                &selected.alias,
                                &selected.library_id,
                                None,
                            ));
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        core_launch::detach_child(child.take());
                        return Err(library_offline_error(
                            &selected.alias,
                            &selected.library_id,
                            None,
                        ));
                    }
                }
            }
            match self.open_fresh(selected) {
                Ok((client, token)) => {
                    core_launch::detach_child(child.take());
                    self.cache_token(selected, key, &token);
                    return Ok((client, token));
                }
                Err(OpenFailure::Connect(_)) => {}
                Err(OpenFailure::Fatal(error)) => {
                    core_launch::detach_child(child.take());
                    return Err(error);
                }
            }
            if Instant::now() >= deadline {
                core_launch::detach_child(child.take());
                return Err(library_offline_error(
                    &selected.alias,
                    &selected.library_id,
                    None,
                ));
            }
            std::thread::sleep(core_launch::READY_POLL);
        }
    }

    fn verify_token(
        &self,
        selected: &SelectedLibrary,
        token: &str,
    ) -> Result<ApiClient, VerifyFailure> {
        let runtime = Path::new(&selected.record.runtime_dir);
        let mut client = ApiClient::connect_data(runtime, token.to_string()).map_err(|error| {
            VerifyFailure::Offline(library_offline_error(
                &selected.alias,
                &selected.library_id,
                Some(connect_outcome(&error)),
            ))
        })?;
        self.verify_identity(selected, &mut client)?;
        Ok(client)
    }

    fn verify_identity(
        &self,
        selected: &SelectedLibrary,
        client: &mut ApiClient,
    ) -> Result<(), VerifyFailure> {
        let server = client
            .server_info()
            .map_err(|error| verify_client_error(selected, error, "server.info"))?;
        if server.library_id != selected.library_id {
            return Err(VerifyFailure::Fatal(library_mismatch_error(
                &selected.alias,
                &selected.library_id,
            )));
        }
        let who = client
            .session_info()
            .map_err(|error| verify_client_error(selected, error, "session.info"))?;
        if who.is_admin {
            return Err(VerifyFailure::Fatal(library_mismatch_error(
                &selected.alias,
                &selected.library_id,
            )));
        }
        let Some(session) = who.session.as_ref() else {
            return Err(VerifyFailure::Fatal(library_mismatch_error(
                &selected.alias,
                &selected.library_id,
            )));
        };
        let identity = &self.inner.identity;
        let matches = who.principal == identity.principal
            && session.principal == identity.principal
            && session.adapter == identity.adapter
            && session.client_name == identity.client_name
            && session.scope.library_id == selected.library_id;
        if !matches {
            return Err(VerifyFailure::Fatal(library_mismatch_error(
                &selected.alias,
                &selected.library_id,
            )));
        }
        Ok(())
    }

    /// Provider used by the hub's shared multi-library search aggregation.
    pub(crate) fn provider_client(
        &self,
        record: &LibraryRecord,
        principal: &PrincipalRef,
    ) -> Result<ApiClient, HubError> {
        let selected = SelectedLibrary {
            alias: record.alias.clone(),
            library_id: record.library_id.clone(),
            record: record.clone(),
        };
        if principal != &self.inner.identity.principal {
            return Err(HubError::new(
                "library_mismatch",
                "configured principal does not match the workspace identity",
            )
            .with_detail("reason", "library_mismatch")
            .with_detail("library_alias", record.alias.clone())
            .with_detail("library_id", record.library_id.clone()));
        }
        self.acquire_session(&selected)
            .map(|(client, _)| client)
            .map_err(|error| api_error_to_provider_hub_error(&selected, error))
    }

    /// Workspace `get_capabilities`: probes every member, ensuring local Cores
    /// on demand, without failing the whole call when one library is offline.
    pub(crate) fn capabilities_tool(&self) -> Result<ToolOutput, ApiError> {
        let snapshot = self.load_snapshot()?;
        let workspace = &snapshot.workspace;
        let visible_tools = crate::schema::visible_tool_names(shiori_api::CapabilityTier::ReadOnly);
        let mut libraries_json = Vec::with_capacity(workspace.libraries.len());
        let mut library_lines = Vec::new();
        for member in &workspace.libraries {
            let default = member.library_alias == workspace.default_library;
            let registration = snapshot
                .tenant_libraries
                .iter()
                .find(|library| library.library_id == member.library_id);
            let name = registration.and_then(|record| record.name.clone());
            let (online, error) = match registration {
                Some(record) if record.alias == member.library_alias => {
                    let selected = SelectedLibrary {
                        alias: member.library_alias.clone(),
                        library_id: member.library_id.clone(),
                        record: record.clone(),
                    };
                    match self.probe(&selected) {
                        Ok(()) => (true, None),
                        Err(api) => (
                            false,
                            Some(compact_status_error(
                                &api,
                                &selected.alias,
                                &selected.library_id,
                            )),
                        ),
                    }
                }
                Some(record) => {
                    let api = library_mismatch_error(&member.library_alias, &member.library_id);
                    let _ = record;
                    (
                        false,
                        Some(compact_status_error(
                            &api,
                            &member.library_alias,
                            &member.library_id,
                        )),
                    )
                }
                None => {
                    let api = library_mismatch_error(&member.library_alias, &member.library_id);
                    (
                        false,
                        Some(compact_status_error(
                            &api,
                            &member.library_alias,
                            &member.library_id,
                        )),
                    )
                }
            };
            let effective_tier = if online {
                json!("read_only")
            } else {
                Value::Null
            };
            let mut entry = serde_json::Map::new();
            entry.insert("alias".to_string(), json!(member.library_alias));
            entry.insert("library_id".to_string(), json!(member.library_id));
            if let Some(name) = &name {
                entry.insert("name".to_string(), json!(name));
            }
            entry.insert("default".to_string(), json!(default));
            entry.insert("online".to_string(), json!(online));
            entry.insert("effective_tier".to_string(), effective_tier.clone());
            if let Some(error) = &error {
                entry.insert("error".to_string(), error.clone());
            }
            libraries_json.push(Value::Object(entry));

            let error_text = error
                .as_ref()
                .map(|value| {
                    format!(
                        "{}: {}",
                        value["code"].as_str().unwrap_or("internal"),
                        value["message"].as_str().unwrap_or("library unavailable")
                    )
                })
                .unwrap_or_else(|| "none".to_string());
            library_lines.push(format!(
                "library: alias={} library_id={} name={} default={} online={} effective_tier={} error={error_text}",
                member.library_alias,
                member.library_id,
                name.as_deref().unwrap_or("-"),
                default,
                online,
                if online { "read_only" } else { "-" },
            ));
        }
        let structured = json!({
            "mode": "workspace",
            "workspace": {
                "id": workspace.id,
                "name": workspace.name,
                "tenant_id": workspace.tenant_id_or_default(),
                "default_library": workspace.default_library,
            },
            "libraries": libraries_json,
            "visible_tools": visible_tools,
        });
        let mut lines = vec![
            "mode=workspace".to_string(),
            format!(
                "workspace: id={} name={} tenant_id={} default_library={}",
                workspace.id,
                workspace.name,
                workspace.tenant_id_or_default(),
                workspace.default_library
            ),
            format!("visible_tools: {}", visible_tools.join(",")),
        ];
        lines.extend(library_lines);
        Ok(ToolOutput {
            content: vec![text_block(lines.join("\n"))],
            structured,
        })
    }

    fn probe(&self, selected: &SelectedLibrary) -> Result<(), ApiError> {
        self.acquire_session(selected).map(|_| ())
    }
}

#[derive(Clone)]
pub(crate) struct WorkspaceSnapshot {
    pub(crate) workspace: WorkspaceRecord,
    pub(crate) tenant_libraries: Vec<LibraryRecord>,
}

#[derive(Clone)]
pub(crate) struct SelectedLibrary {
    pub(crate) alias: String,
    pub(crate) library_id: String,
    pub(crate) record: LibraryRecord,
}

impl WorkspaceSnapshot {
    pub(crate) fn select(
        &self,
        spec: Option<&str>,
        field: &str,
    ) -> Result<SelectedLibrary, ApiError> {
        let member = match spec {
            Some(raw) => {
                let trimmed = raw.trim();
                self.workspace
                    .libraries
                    .iter()
                    .find(|member| member.library_alias == trimmed || member.library_id == trimmed)
                    .ok_or_else(|| {
                        invalid_request_error(field, "library_not_found", "library not found")
                    })?
            }
            None => self
                .workspace
                .libraries
                .iter()
                .find(|member| member.library_alias == self.workspace.default_library)
                .ok_or_else(internal_error)?,
        };
        self.selected_for_member(member)
    }

    /// Resource URIs address a member by workspace alias only.
    pub(crate) fn select_by_resource_alias(
        &self,
        alias: &str,
    ) -> Result<SelectedLibrary, ApiError> {
        let member = self
            .workspace
            .libraries
            .iter()
            .find(|member| member.library_alias == alias)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        self.selected_for_member(member)
    }

    fn selected_for_member(
        &self,
        member: &shiori_hub::WorkspaceLibrary,
    ) -> Result<SelectedLibrary, ApiError> {
        let record = self
            .tenant_libraries
            .iter()
            .find(|library| {
                library.library_id == member.library_id && library.alias == member.library_alias
            })
            .cloned()
            .ok_or_else(|| library_mismatch_error(&member.library_alias, &member.library_id))?;
        Ok(SelectedLibrary {
            alias: member.library_alias.clone(),
            library_id: member.library_id.clone(),
            record,
        })
    }

    /// Validates and normalizes an explicit multi-library selector.
    pub(crate) fn resolve_explicit_libraries(
        &self,
        specs: &[String],
    ) -> Result<Vec<String>, ApiError> {
        if specs.is_empty() {
            return Err(invalid_request_error(
                "libraries",
                "empty_selection",
                "libraries selection must not be empty",
            ));
        }
        let mut selected = Vec::with_capacity(specs.len());
        let mut seen = HashSet::new();
        for raw in specs {
            let trimmed = raw.trim();
            let member = self
                .workspace
                .libraries
                .iter()
                .find(|member| member.library_alias == trimmed || member.library_id == trimmed)
                .ok_or_else(|| {
                    invalid_request_error("libraries", "library_not_found", "library not found")
                })?;
            if !seen.insert(member.library_id.clone()) {
                return Err(invalid_request_error(
                    "libraries",
                    "duplicate_library",
                    "libraries selection contains duplicate libraries",
                ));
            }
            selected.push(member.library_id.clone());
        }
        Ok(selected)
    }

    pub(crate) fn alias_for_library_id(&self, library_id: &str) -> Option<String> {
        self.workspace
            .libraries
            .iter()
            .find(|member| member.library_id == library_id)
            .map(|member| member.library_alias.clone())
            .or_else(|| {
                self.tenant_libraries
                    .iter()
                    .find(|record| record.library_id == library_id)
                    .map(|record| record.alias.clone())
            })
    }

    fn export_forbidden_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        for member in &self.workspace.libraries {
            if let Some(record) = self
                .tenant_libraries
                .iter()
                .find(|library| library.library_id == member.library_id)
            {
                dirs.push(normalized_absolute(Path::new(&record.library_dir)));
                dirs.push(normalized_absolute(Path::new(&record.runtime_dir)));
            }
        }
        dirs
    }
}

fn validate_workspace_record(workspace: &WorkspaceRecord, tenant: &str) -> Result<(), ApiError> {
    let valid = workspace.id == workspace.id.trim()
        && !workspace.id.is_empty()
        && !workspace.name.trim().is_empty()
        && workspace.tenant_id_or_default() == tenant
        && !workspace.libraries.is_empty()
        && !workspace.default_library.is_empty()
        && workspace.libraries.iter().all(|member| {
            shiori_hub::library::validate_alias(&member.library_alias).is_ok()
                && !member.library_id.is_empty()
        })
        && workspace
            .libraries
            .iter()
            .any(|member| member.library_alias == workspace.default_library);
    if !valid {
        return Err(internal_error());
    }
    let mut aliases = HashSet::new();
    let mut ids = HashSet::new();
    for member in &workspace.libraries {
        if !aliases.insert(&member.library_alias) || !ids.insert(&member.library_id) {
            return Err(internal_error());
        }
    }
    Ok(())
}

enum VerifyFailure {
    RetryableSession,
    Offline(ApiError),
    Fatal(ApiError),
}

enum OpenFailure {
    Connect(Option<String>),
    Fatal(ApiError),
}

fn verify_client_error(
    selected: &SelectedLibrary,
    error: ClientError,
    context: &str,
) -> VerifyFailure {
    match error {
        ClientError::Api(api)
            if session_retryable(&api)
                || (api.code == ErrorCode::OutOfScope
                    && api.details.get("reason").and_then(Value::as_str)
                        == Some("scope_mismatch")) =>
        {
            VerifyFailure::RetryableSession
        }
        ClientError::Api(api) if api.code == ErrorCode::OutOfScope => VerifyFailure::Fatal(
            library_mismatch_error(&selected.alias, &selected.library_id),
        ),
        ClientError::Api(api) => {
            let _ = context;
            VerifyFailure::Fatal(api)
        }
        other => VerifyFailure::Offline(library_offline_error(
            &selected.alias,
            &selected.library_id,
            Some(connect_outcome(&other)),
        )),
    }
}

pub(crate) fn session_retryable(error: &ApiError) -> bool {
    if error.code != ErrorCode::Unauthenticated {
        return false;
    }
    matches!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_token" | "session_revoked" | "session_expired")
    )
}

pub(crate) fn connect_outcome(error: &ClientError) -> &'static str {
    match error {
        ClientError::Io(io) => match io.kind() {
            std::io::ErrorKind::ConnectionRefused => "connection_refused",
            std::io::ErrorKind::NotFound => "endpoint_missing",
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "timeout",
            std::io::ErrorKind::NetworkUnreachable
            | std::io::ErrorKind::HostUnreachable
            | std::io::ErrorKind::AddrNotAvailable => "unreachable",
            _ => "io_error",
        },
        ClientError::Protocol(_) | ClientError::FrameTooLarge { .. } => "protocol_error",
        ClientError::Api(_) => "api_error",
    }
}

pub(crate) fn offline_error_from_client(
    selected: &SelectedLibrary,
    error: &ClientError,
) -> ApiError {
    match error {
        ClientError::Api(api) => api.clone(),
        other => library_offline_error(
            &selected.alias,
            &selected.library_id,
            Some(connect_outcome(other)),
        ),
    }
}

fn has_tcp_descriptor(selected: &SelectedLibrary) -> bool {
    let runtime = Path::new(&selected.record.runtime_dir);
    for channel in [shiori_api::Channel::Data, shiori_api::Channel::Admin] {
        if matches!(
            shiori_api::read_tcp_descriptor(runtime, channel),
            Ok(Some(_))
        ) {
            return true;
        }
    }
    false
}

pub(crate) fn invalid_request_error(
    field: &str,
    reason: &str,
    message: impl Into<String>,
) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(crate) fn library_mismatch_error(alias: &str, library_id: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "configured library does not match the library served by Core",
    )
    .with_detail("reason", "library_mismatch")
    .with_detail("library_alias", alias)
    .with_detail("library_id", library_id)
}

pub(crate) fn library_offline_error(
    alias: &str,
    library_id: &str,
    outcome: Option<&str>,
) -> ApiError {
    let mut error = ApiError::new(ErrorCode::Conflict, "library is offline")
        .with_detail("reason", "library_offline")
        .with_detail("library_alias", alias)
        .with_detail("library_id", library_id);
    if let Some(outcome) = outcome {
        error = error.with_detail("connect_outcome", outcome);
    }
    error
}

pub(crate) fn data_only_unsupported_error(alias: &str, library_id: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, "library is offline")
        .with_detail("reason", DATA_ONLY_UNSUPPORTED)
        .with_detail("library_alias", alias)
        .with_detail("library_id", library_id)
}

pub(crate) fn internal_error() -> ApiError {
    ApiError::new(ErrorCode::Internal, "internal error")
}

pub(crate) fn workspace_not_found_error() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
        .with_detail("reason", "workspace_not_found")
}

fn export_path_error() -> ApiError {
    invalid_request_error(
        "target_dir",
        "path_not_allowed",
        "target_dir must not overlap a workspace library or runtime directory",
    )
}

pub(crate) fn validate_export_target(
    snapshot: &WorkspaceSnapshot,
    raw: &str,
) -> Result<(), ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Ok(());
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        return Err(export_path_error());
    }
    if !meta.is_dir() {
        return Ok(());
    }
    let Ok(canonical) = fs::canonicalize(path) else {
        return Ok(());
    };
    if canonical.parent().is_none() {
        return Err(export_path_error());
    }
    let forbidden = snapshot.export_forbidden_dirs();
    if forbidden
        .iter()
        .any(|directory| paths_overlap(&canonical, directory))
    {
        return Err(export_path_error());
    }
    Ok(())
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

fn normalized_absolute(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy();
    let trimmed = text.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return absolute;
    }
    let candidate = PathBuf::from(trimmed);
    if candidate.parent().is_none() && absolute.parent().is_none() {
        absolute
    } else {
        candidate
    }
}

fn compact_status_error(error: &ApiError, alias: &str, library_id: &str) -> Value {
    let reason = error
        .details
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    match reason {
        "library_mismatch" => json!({
            "code": "library_mismatch",
            "message": "library identity mismatch",
            "details": {
                "reason": "library_mismatch",
                "library_alias": alias,
                "library_id": library_id,
            },
        }),
        "library_offline" | "data_only_unsupported" => {
            let mut details = serde_json::Map::new();
            details.insert("reason".to_string(), json!(reason));
            details.insert("library_alias".to_string(), json!(alias));
            details.insert("library_id".to_string(), json!(library_id));
            if let Some(outcome) = error.details.get("connect_outcome") {
                details.insert("connect_outcome".to_string(), outcome.clone());
            }
            json!({
                "code": "library_offline",
                "message": "library is offline",
                "details": Value::Object(details),
            })
        }
        _ => {
            let mut details = serde_json::Map::new();
            details.insert("library_alias".to_string(), json!(alias));
            details.insert("library_id".to_string(), json!(library_id));
            if !reason.is_empty() {
                details.insert("reason".to_string(), json!(reason));
            }
            json!({
                "code": error.code.as_str(),
                "message": error.message,
                "details": Value::Object(details),
            })
        }
    }
}

fn api_error_to_provider_hub_error(selected: &SelectedLibrary, error: ApiError) -> HubError {
    let reason = error
        .details
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    let code = match (error.code, reason) {
        (ErrorCode::Conflict, "library_mismatch") => "library_mismatch",
        (ErrorCode::Conflict, "library_offline" | "data_only_unsupported") => "library_offline",
        _ => error.code.as_str(),
    };
    let mut hub_error = HubError::new(code, error.message)
        .with_detail("library_alias", selected.alias.clone())
        .with_detail("library_id", selected.library_id.clone());
    for (key, value) in error.details {
        if key != "library_alias" && key != "library_id" && key != "api_code" {
            hub_error = hub_error.with_detail(&key, value);
        }
    }
    hub_error
}

fn details_map(details: &Value) -> BTreeMap<String, Value> {
    details
        .as_object()
        .map(|object| {
            object
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn error_code_from_str(code: &str) -> ErrorCode {
    match code {
        "invalid_request" => ErrorCode::InvalidRequest,
        "unauthenticated" => ErrorCode::Unauthenticated,
        "capability_required" => ErrorCode::CapabilityRequired,
        "out_of_scope" => ErrorCode::OutOfScope,
        "not_found" => ErrorCode::NotFound,
        "stale_revision" => ErrorCode::StaleRevision,
        "stale_version" => ErrorCode::StaleVersion,
        "conflict" => ErrorCode::Conflict,
        "unsupported_type" => ErrorCode::UnsupportedType,
        "rate_limited" => ErrorCode::RateLimited,
        "job_failed" => ErrorCode::JobFailed,
        _ => ErrorCode::Internal,
    }
}

pub(crate) fn hub_error_to_api(error: HubError, snapshot: Option<&WorkspaceSnapshot>) -> ApiError {
    let details = details_map(&error.details);
    let reason = details
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let alias = details
        .get("library_alias")
        .and_then(Value::as_str)
        .map(str::to_string);
    let library_id = details
        .get("library_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    match error.code.as_str() {
        "library_offline" => {
            let alias_value = alias.or_else(|| {
                library_id
                    .as_deref()
                    .and_then(|id| snapshot.and_then(|snap| snap.alias_for_library_id(id)))
            });
            let alias_text = alias_value.as_deref().unwrap_or("");
            let id_text = library_id.as_deref().unwrap_or("");
            if reason == DATA_ONLY_UNSUPPORTED {
                return data_only_unsupported_error(alias_text, id_text);
            }
            let outcome = details.get("connect_outcome").and_then(Value::as_str);
            library_offline_error(alias_text, id_text, outcome)
        }
        "library_mismatch" => library_mismatch_error(
            alias.as_deref().unwrap_or(""),
            library_id.as_deref().unwrap_or(""),
        ),
        "core_transport_error" | "core_protocol_error" | "frame_too_large" => {
            library_offline_error(
                alias.as_deref().unwrap_or(""),
                library_id.as_deref().unwrap_or(""),
                None,
            )
        }
        "invalid_request" => {
            if reason == "library_not_in_workspace" {
                return invalid_request_error(
                    "libraries",
                    "library_not_found",
                    "library not found",
                );
            }
            let mut api = ApiError::new(ErrorCode::InvalidRequest, error.message);
            for (key, value) in details {
                api.details.insert(key, value);
            }
            api
        }
        "not_found" => {
            let mut api = ApiError::new(
                ErrorCode::NotFound,
                if reason == "workspace_not_found" {
                    "resource not found".to_string()
                } else {
                    error.message
                },
            );
            for (key, value) in details {
                api.details.insert(key, value);
            }
            api
        }
        "conflict" => {
            let mut api = ApiError::new(ErrorCode::Conflict, error.message);
            for (key, value) in details {
                api.details.insert(key, value);
            }
            if !api.details.contains_key("library_alias")
                && let Some(alias_value) = library_id
                    .as_deref()
                    .and_then(|id| snapshot.and_then(|snap| snap.alias_for_library_id(id)))
            {
                api.details
                    .insert("library_alias".to_string(), json!(alias_value));
            }
            api
        }
        code => {
            let mut api = ApiError::new(error_code_from_str(code), error.message);
            for (key, value) in details {
                api.details.insert(key, value);
            }
            api
        }
    }
}
