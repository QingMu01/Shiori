//! Envelope validation, authentication, capability checks and method dispatch.

use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value};
use shiori_api::{
    ApiError, ApiResponse, Channel, ErrorCode, Event, EventsReadParams, EventsReadResult,
    SessionWhoAmIResult, ShutdownResult,
};

use crate::process::auth::{
    admin_channel_error, capability_error, method_spec, sha256_hex, tier_allows,
};
use crate::process::sessions::SessionRow;
use crate::process::state::CoreState;
use crate::storage::store::AuditRecord;
use crate::storage::time::{now_epoch, now_millis, now_rfc3339};

pub struct DispatchResponse {
    pub response: ApiResponse,
    pub close_connection: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Local,
    Tcp,
}

pub(crate) enum AuthContext {
    Admin,
    Session(Box<SessionRow>),
}

impl AuthContext {
    pub(crate) fn is_admin(&self) -> bool {
        matches!(self, AuthContext::Admin)
    }

    pub(crate) fn principal(&self) -> shiori_api::PrincipalRef {
        match self {
            AuthContext::Admin => crate::process::sessions::admin_principal_ref(),
            AuthContext::Session(row) => row.principal.clone(),
        }
    }

    pub(crate) fn session(&self) -> Option<&SessionRow> {
        match self {
            AuthContext::Admin => None,
            AuthContext::Session(row) => Some(row.as_ref()),
        }
    }

    pub(crate) fn idempotency_principal(&self) -> String {
        match self {
            AuthContext::Admin => "admin:local-admin".to_string(),
            AuthContext::Session(row) => row.session_id.clone(),
        }
    }

    pub(crate) fn actor_ref(&self) -> shiori_api::ActorRef {
        match self {
            AuthContext::Admin => shiori_api::ActorRef {
                kind: shiori_api::ActorKind::Human,
                principal_id: Some(crate::process::sessions::ADMIN_PRINCIPAL_ID.to_string()),
                session_id: None,
            },
            AuthContext::Session(row) => shiori_api::ActorRef {
                kind: match row.principal.kind {
                    shiori_api::PrincipalKind::Ai => shiori_api::ActorKind::Ai,
                    shiori_api::PrincipalKind::Human => shiori_api::ActorKind::Human,
                },
                principal_id: Some(row.principal.id.clone()),
                session_id: Some(row.session_id.clone()),
            },
        }
    }

    /// Actor summary embedded in collaboration event payloads. Never includes
    /// tokens or secrets; matches the audit principal fields.
    pub(crate) fn event_actor(&self) -> Value {
        match self {
            AuthContext::Admin => serde_json::json!({
                "principal_kind": "human",
                "principal_id": crate::process::sessions::ADMIN_PRINCIPAL_ID,
                "session_id": Value::Null,
                "adapter": "admin",
            }),
            AuthContext::Session(row) => serde_json::json!({
                "principal_kind": principal_kind_name(row),
                "principal_id": row.principal.id,
                "session_id": row.session_id,
                "adapter": row.adapter,
            }),
        }
    }

    pub(crate) fn field_source(
        &self,
        written_at: &str,
        based_on_version_id: Option<&str>,
    ) -> shiori_api::FieldSource {
        let based_on_version_id = based_on_version_id.map(str::to_string);
        let (kind, principal_id, session_id, adapter) = match self {
            AuthContext::Admin => (
                shiori_api::FieldSourceKind::Admin,
                Some(crate::process::sessions::ADMIN_PRINCIPAL_ID.to_string()),
                None,
                None,
            ),
            AuthContext::Session(row) => (
                match row.principal.kind {
                    shiori_api::PrincipalKind::Ai => shiori_api::FieldSourceKind::Ai,
                    shiori_api::PrincipalKind::Human => shiori_api::FieldSourceKind::Human,
                },
                Some(row.principal.id.clone()),
                Some(row.session_id.clone()),
                Some(row.adapter.clone()),
            ),
        };
        shiori_api::FieldSource {
            kind,
            principal_id,
            session_id,
            adapter,
            written_at: written_at.to_string(),
            based_on_version_id,
            review_status: Some(crate::metadata::default_review_status(kind)),
            reviewed_at: None,
            reviewer_id: None,
            policy: None,
            promotion_batch: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn audit_record<'a>(
        &'a self,
        at: &'a str,
        request_id: &'a str,
        command: &'a str,
        resource: Option<&'a str>,
        result: &'a str,
        error_code: Option<&'a str>,
        detail: Value,
    ) -> AuditRecord<'a> {
        match self {
            AuthContext::Admin => AuditRecord {
                at,
                principal_kind: Some("human"),
                principal_id: Some(crate::process::sessions::ADMIN_PRINCIPAL_ID),
                session_id: None,
                adapter: None,
                request_id: Some(request_id),
                command,
                resource,
                result,
                error_code,
                detail,
            },
            AuthContext::Session(row) => AuditRecord {
                at,
                principal_kind: Some(principal_kind_name(row)),
                principal_id: Some(row.principal.id.as_str()),
                session_id: Some(row.session_id.as_str()),
                adapter: Some(row.adapter.as_str()),
                request_id: Some(request_id),
                command,
                resource,
                result,
                error_code,
                detail,
            },
        }
    }
}

pub fn handle_line(state: &CoreState, channel: Channel, line: &[u8]) -> DispatchResponse {
    handle_line_on(state, channel, TransportKind::Local, line)
}

pub fn handle_line_on(
    state: &CoreState,
    channel: Channel,
    transport: TransportKind,
    line: &[u8],
) -> DispatchResponse {
    handle_line_on_with_peer(state, channel, transport, line, None)
}

/// Same as [`handle_line_on`] with an optional peer-liveness probe used by
/// long-poll requests to stop waiting when the client disconnects.
pub fn handle_line_on_with_peer(
    state: &CoreState,
    channel: Channel,
    transport: TransportKind,
    line: &[u8],
    peer_closed: Option<&dyn Fn() -> bool>,
) -> DispatchResponse {
    let parsed: Value = match serde_json::from_slice(line) {
        Ok(value) => value,
        Err(_) => {
            return DispatchResponse {
                response: ApiResponse::failure(
                    None,
                    ApiError::new(ErrorCode::InvalidRequest, "request is not valid JSON"),
                ),
                close_connection: true,
            };
        }
    };
    let Some(object) = parsed.as_object() else {
        return DispatchResponse {
            response: ApiResponse::failure(
                None,
                ApiError::new(
                    ErrorCode::InvalidRequest,
                    "request envelope must be a JSON object",
                ),
            ),
            close_connection: false,
        };
    };

    let id_value = object.get("id");
    let echo_id = id_value
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.chars().count() <= 128)
        .map(str::to_string);

    let fail = |error: ApiError| DispatchResponse {
        response: ApiResponse::failure(echo_id.clone(), error),
        close_connection: false,
    };

    // Protocol version is checked before anything else so incompatible
    // clients get a stable upgrade hint.
    match object.get("protocol_version") {
        None => {
            return fail(
                crate::process::params::invalid_params("missing field `protocol_version`")
                    .with_detail("field", "protocol_version")
                    .with_detail("reason", "missing_field"),
            );
        }
        Some(Value::String(version)) if version == shiori_api::PROTOCOL_VERSION => {}
        Some(Value::String(_)) => {
            return fail(
                crate::process::params::invalid_params("unsupported protocol version")
                    .with_detail("reason", "unsupported_protocol_version")
                    .with_detail(
                        "supported_protocol_versions",
                        serde_json::json!([shiori_api::PROTOCOL_VERSION]),
                    ),
            );
        }
        Some(_) => {
            return fail(
                crate::process::params::invalid_params("protocol_version must be a string")
                    .with_detail("field", "protocol_version")
                    .with_detail("reason", "invalid_type"),
            );
        }
    }

    match id_value {
        None => {
            return DispatchResponse {
                response: ApiResponse::failure(
                    None,
                    crate::process::params::invalid_params("missing field `id`")
                        .with_detail("field", "id")
                        .with_detail("reason", "missing_field"),
                ),
                close_connection: false,
            };
        }
        Some(Value::String(id)) if !id.is_empty() && id.chars().count() <= 128 => {}
        Some(Value::String(_)) => {
            return DispatchResponse {
                response: ApiResponse::failure(
                    None,
                    crate::process::params::invalid_params("id must be 1 to 128 characters")
                        .with_detail("field", "id")
                        .with_detail("reason", "out_of_range"),
                ),
                close_connection: false,
            };
        }
        Some(_) => {
            return DispatchResponse {
                response: ApiResponse::failure(
                    None,
                    crate::process::params::invalid_params("id must be a string")
                        .with_detail("field", "id")
                        .with_detail("reason", "invalid_type"),
                ),
                close_connection: false,
            };
        }
    }

    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "protocol_version" | "id" | "method" | "params" | "token" | "idempotency_key"
        ) {
            return fail(crate::process::params::unknown_field(
                key,
                "request envelope",
            ));
        }
    }

    let Some(Value::String(method)) = object.get("method") else {
        let error = match object.get("method") {
            None => crate::process::params::invalid_params("missing field `method`")
                .with_detail("field", "method")
                .with_detail("reason", "missing_field"),
            Some(Value::String(_)) => {
                crate::process::params::invalid_params("method must not be empty")
                    .with_detail("field", "method")
                    .with_detail("reason", "invalid_value")
            }
            Some(_) => crate::process::params::invalid_params("method must be a string")
                .with_detail("field", "method")
                .with_detail("reason", "invalid_type"),
        };
        return fail(error);
    };
    if method.is_empty() {
        return fail(
            crate::process::params::invalid_params("method must not be empty")
                .with_detail("field", "method")
                .with_detail("reason", "invalid_value"),
        );
    }
    let Some(spec) = method_spec(method) else {
        return fail(
            crate::process::params::invalid_params(format!("unknown method `{method}`"))
                .with_detail("field", "method")
                .with_detail("reason", "unknown_method"),
        );
    };

    let params_value = match object.get("params") {
        None => Value::Object(Map::new()),
        Some(Value::Object(map)) => Value::Object(map.clone()),
        Some(_) => {
            return fail(
                crate::process::params::invalid_params("params must be an object")
                    .with_detail("field", "params")
                    .with_detail("reason", "invalid_type"),
            );
        }
    };

    let token = match object.get("token") {
        None => None,
        Some(Value::String(token)) => Some(token.clone()),
        Some(_) => {
            return fail(
                crate::process::params::invalid_params("token must be a string")
                    .with_detail("field", "token")
                    .with_detail("reason", "invalid_type"),
            );
        }
    };

    let idempotency_key = match object.get("idempotency_key") {
        None => None,
        Some(Value::String(key)) => {
            let valid = !key.is_empty()
                && key.chars().count() <= 128
                && key
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-'));
            if !valid {
                return fail(
                    crate::process::params::invalid_params(
                        "idempotency_key must be 1-128 characters of A-Za-z0-9._:-",
                    )
                    .with_detail("field", "idempotency_key")
                    .with_detail("reason", "invalid_idempotency_key"),
                );
            }
            Some(key.clone())
        }
        Some(_) => {
            return fail(
                crate::process::params::invalid_params("idempotency_key must be a string")
                    .with_detail("field", "idempotency_key")
                    .with_detail("reason", "invalid_type"),
            );
        }
    };

    let request_id = echo_id.clone().unwrap_or_default();
    if method == "session.open" {
        let failure = if channel != Channel::Data {
            crate::process::params::invalid_params(
                "session.open is only available on the data channel",
            )
            .with_detail("reason", "data_channel_only")
        } else if transport == TransportKind::Tcp {
            crate::process::params::invalid_params(
                "session.open is disabled on the TCP data channel; issue a session through the admin channel",
            )
            .with_detail("reason", "tcp_bootstrap_disabled")
            .with_detail("channel", "data")
            .with_detail("transport", "tcp")
        } else if token.is_some() {
            crate::process::params::invalid_params("session.open does not accept a token")
                .with_detail("field", "token")
                .with_detail("reason", "token_not_allowed")
        } else if idempotency_key.is_some() {
            crate::process::params::invalid_params("session.open does not support idempotency_key")
                .with_detail("field", "idempotency_key")
                .with_detail("reason", "idempotency_key_not_supported")
        } else {
            let (result, _audit_written) =
                crate::process::sessions::open(state, &params_value, &request_id);
            let response = match result {
                Ok(value) => ApiResponse::success(echo_id, value),
                Err(error) => ApiResponse::failure(echo_id, error),
            };
            return DispatchResponse {
                response,
                close_connection: false,
            };
        };
        return DispatchResponse {
            response: ApiResponse::failure(echo_id, failure),
            close_connection: false,
        };
    }
    let auth = match authenticate(state, channel, token, method, &request_id) {
        Ok(auth) => auth,
        Err(error) => {
            return DispatchResponse {
                response: ApiResponse::failure(echo_id, error),
                close_connection: false,
            };
        }
    };

    if let Some(row) = auth.session()
        && row.scope_library_id != state.library_id()
    {
        return DispatchResponse {
            response: ApiResponse::failure(
                echo_id,
                ApiError::new(
                    ErrorCode::OutOfScope,
                    "session scope does not include this library",
                )
                .with_detail("reason", "scope_mismatch"),
            ),
            close_connection: false,
        };
    }

    let capability_check: Result<(), ApiError> = if spec.admin_only && channel == Channel::Data {
        Err(admin_channel_error(method))
    } else if !spec.admin_only && channel == Channel::Data {
        match auth.session() {
            Some(row) if tier_allows(row.tier, spec.required_tier) => Ok(()),
            Some(row) => Err(crate::approvals::capability_approval_error(
                state,
                &auth,
                row,
                spec.required_tier,
                method,
                &request_id,
            )),
            None => Err(capability_error(
                spec.required_tier,
                shiori_api::CapabilityTier::ReadOnly,
                method,
            )),
        }
    } else {
        Ok(())
    };

    let (result, audit_written) = match capability_check {
        Err(error) => (Err(error), false),
        Ok(()) => {
            if let Err(error) = enforce_data_quota(state, channel, &auth, method, &params_value) {
                (Err(error), false)
            } else if method == "admin.session.issue" && idempotency_key.is_some() {
                (
                    Err(crate::process::params::invalid_params(
                        "admin.session.issue does not support idempotency_key",
                    )
                    .with_detail("field", "idempotency_key")
                    .with_detail("reason", "idempotency_key_not_supported")),
                    false,
                )
            } else {
                dispatch_authenticated(
                    state,
                    channel,
                    &auth,
                    method,
                    &params_value,
                    idempotency_key.as_deref(),
                    &request_id,
                    peer_closed,
                )
            }
        }
    };

    if channel == Channel::Admin
        && !audit_written
        && !is_read_only_ordinary_method(method)
        && method != "admin.upload_session.put"
        && method != "admin.approval.execute"
    {
        record_admin_audit(state, &auth, method, &params_value, &request_id, &result);
    }

    let response = match result {
        Ok(value) => ApiResponse::success(echo_id, value),
        Err(error) => ApiResponse::failure(echo_id, error),
    };
    DispatchResponse {
        response,
        close_connection: false,
    }
}

fn enforce_data_quota(
    state: &CoreState,
    channel: Channel,
    auth: &AuthContext,
    method: &str,
    params_value: &Value,
) -> Result<(), ApiError> {
    if channel != Channel::Data {
        return Ok(());
    }
    let Some(session) = auth.session() else {
        return Ok(());
    };
    let quota = &session.quota;
    // Non-counting checks run first so a request rejected by batch or content
    // quotas never consumes request-rate counters.
    crate::process::quota::enforce_batch_quota(method, params_value, quota)?;
    if method == "content.read" {
        crate::process::quota::enforce_content_quota(params_value, quota)?;
    }
    state
        .quota
        .check_request(&session.session_id, quota, now_millis())?;
    Ok(())
}

fn is_read_only_ordinary_method(method: &str) -> bool {
    matches!(
        method,
        "server.info"
            | "session.info"
            | "session.capabilities"
            | "events.read"
            | "events.watch"
            | "assets.get"
            | "assets.search"
            | "assets.find_similar"
            | "facets.list"
            | "previews.get"
            | "previews.read"
            | "previews.timed"
            | "previews.model"
            | "content.read"
            | "content.audition"
            | "jobs.get"
            | "jobs.list"
            | "collections.list"
            | "candidates.get"
            | "candidates.list"
            | "candidates.preview"
            | "analysis.coverage"
            | "assets.frame_structure.detect"
            | "deliveries.list"
            | "deliveries.get"
            | "admin.upload_session.list"
            | "admin.retention.get"
            | "admin.trash.list"
            | "admin.analysis.provider.list"
            | "admin.analysis.settings.get"
            | "admin.analysis.policy.get"
            | "admin.analysis.policy.list"
            | "admin.analysis.batch.preview"
            | "admin.analysis.usage"
            | "admin.analysis.capabilities"
            | "admin.analysis.switch.preview"
            | "admin.analysis.index.status"
            | "admin.field_policy.get"
            | "admin.field_policy.list"
            | "assets.rights.get"
            | "admin.tag_promotion.get"
            | "admin.tag_promotion.list"
            | "admin.controlled_terms.list"
            | "admin.approval.policy.get"
            | "admin.approval.list"
            | "admin.approval.get"
            | "admin.backup.verify"
            | "admin.jobs.diagnose"
            | "admin.rights.get"
            | "admin.access.rule.get"
            | "admin.access.rule.list"
            | "admin.transfer.preflight"
            | "admin.transfer.status"
            | "admin.tenant.get"
            | "admin.tenant.stats"
            | "admin.search_service.get"
            | "admin.conflict_decisions.list"
    )
}

#[allow(clippy::too_many_arguments)]
fn dispatch_authenticated(
    state: &CoreState,
    channel: Channel,
    auth: &AuthContext,
    method: &str,
    params_value: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
    peer_closed: Option<&dyn Fn() -> bool>,
) -> (Result<Value, ApiError>, bool) {
    match method {
        "server.info" => {
            let result = state.server_info().and_then(|info| {
                serde_json::to_value(info)
                    .map_err(|error| crate::storage::db::internal_error("encode", error))
            });
            (result, false)
        }
        "session.info" => (session_info(auth), false),
        "session.capabilities" => (crate::process::sessions::capabilities(state, auth), false),
        "candidates.create" => crate::collab::candidates::create(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "candidates.get" => crate::collab::candidates::get(state, auth, params_value),
        "candidates.update" => crate::collab::candidates::update(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "candidates.delete" => crate::collab::candidates::delete(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "candidates.list" => crate::collab::candidates::list(state, auth, params_value),
        "candidates.preview" => crate::collab::candidates::preview(state, auth, params_value),
        "candidates.update_metadata" => crate::collab::candidates::update_metadata(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "assets.find_similar" => crate::search::similar::find_similar(state, auth, params_value),
        "jobs.cancel" => crate::jobs::cancel(state, auth, params_value),
        "events.read" => (events_read(state, auth, params_value), false),
        "events.watch" => (events_watch(state, auth, params_value, peer_closed), false),
        "admin.conflict_decisions.list" => {
            crate::collab::list_conflict_decisions(state, params_value)
        }
        "admin.server.info" => {
            let result = state.admin_server_info().and_then(|info| {
                serde_json::to_value(info)
                    .map_err(|error| crate::storage::db::internal_error("encode", error))
            });
            (result, false)
        }
        "admin.shutdown" => {
            let result = dispatch_admin_shutdown(state, params_value);
            (result, false)
        }
        "approval.request" => {
            crate::approvals::request(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.approval.policy.get" => crate::approvals::policy_get(state, params_value),
        "admin.approval.policy.set" => {
            crate::approvals::policy_set(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.approval.list" => crate::approvals::admin_list(state, params_value),
        "admin.approval.get" => crate::approvals::admin_get(state, params_value),
        "admin.approval.decide" => {
            crate::approvals::decide(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.approval.execute" => {
            crate::approvals::execute(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.approval.revoke" => {
            crate::approvals::revoke(state, auth, params_value, idempotency_key, request_id)
        }
        "session.open" => crate::process::sessions::open(state, params_value, request_id),
        "admin.session.issue" => crate::process::sessions::issue(state, params_value, request_id),
        "admin.session.list" => crate::process::sessions::list(state, params_value),
        "admin.session.refresh" => {
            crate::process::sessions::refresh(state, params_value, idempotency_key, request_id)
        }
        "admin.session.set_tier" => {
            crate::process::sessions::set_tier(state, params_value, idempotency_key, request_id)
        }
        "admin.session.revoke" => {
            crate::process::sessions::revoke(state, params_value, idempotency_key, request_id)
        }
        "admin.import_root.add" => {
            crate::import::roots::add(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.import_root.list" => crate::import::roots::list(state, params_value),
        "admin.import_root.remove" => {
            crate::import::roots::remove(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.maintenance.gc" => {
            crate::library::maintenance::gc(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.maintenance.pause_derived" => crate::library::maintenance::pause_or_resume(
            state,
            auth,
            true,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.maintenance.resume_derived" => crate::library::maintenance::pause_or_resume(
            state,
            auth,
            false,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.maintenance.pause_index" => crate::library::maintenance::pause_or_resume_index(
            state,
            auth,
            true,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.maintenance.resume_index" => crate::library::maintenance::pause_or_resume_index(
            state,
            auth,
            false,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.maintenance.rebuild_index" => crate::library::maintenance::rebuild_index(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.backup.create" => {
            crate::backup::create(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.backup.verify" => crate::backup::verify(state, params_value),
        "admin.backup.restore" => {
            crate::backup::restore(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.media_index.submit" => crate::timed::media_index::submit(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.jobs.diagnose" => crate::jobs::diagnose(state, params_value),
        "assets.rights.get" => crate::access::rights::assets_get(state, auth, params_value),
        "admin.rights.get" => crate::access::rights::admin_get(state, params_value),
        "admin.rights.revise" => {
            crate::access::rights::revise(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.rights.backfill" => {
            crate::access::rights::backfill(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.rights.revert" => {
            crate::access::rights::revert(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.access.rule.get" => crate::access::rule_get(state, params_value),
        "admin.access.rule.list" => crate::access::rule_list(state, params_value),
        "admin.access.rule.set" => {
            crate::access::rule_set(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.access.rule.delete" => {
            crate::access::rule_delete(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.transfer.preflight" => crate::transfer::preflight(state, params_value),
        "admin.transfer.export" => {
            crate::transfer::export(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.transfer.import" => {
            crate::transfer::import(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.transfer.finalize" => {
            crate::transfer::finalize(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.transfer.status" => crate::transfer::status(state, params_value),
        "admin.tenant.get" => crate::library::tenant::get(state, params_value),
        "admin.tenant.set" => {
            crate::library::tenant::set(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.tenant.ensure" => {
            crate::library::tenant::ensure(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.tenant.stats" => crate::library::tenant::stats(state, params_value),
        "admin.search_service.get" => crate::search::search_service_core::get(state, params_value),
        "admin.search_service.set" => crate::search::search_service_core::set(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.search_service.sync" => crate::search::search_service_core::sync(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "assets.import.plan" => {
            crate::import::plan(state, auth, params_value, idempotency_key, request_id)
        }
        "assets.import.commit" => {
            crate::import::commit(state, auth, params_value, idempotency_key, request_id)
        }
        "previews.get" => crate::preview::get(state, auth, params_value),
        "previews.read" => crate::preview::read(state, auth, params_value),
        "previews.timed" => crate::timed::previews_timed(state, auth, params_value),
        "previews.model" => crate::content::previews_model(state, auth, params_value),
        "assets.get" => crate::assets::get(state, auth, params_value),
        "assets.search" => crate::search::search_for_session(state, params_value, auth),
        "facets.list" => crate::search::facets_for_auth(state, auth, params_value),
        "assets.update_metadata" => {
            crate::assets::update_metadata(state, auth, params_value, idempotency_key, request_id)
        }
        "assets.revert_metadata" => crate::metadata::commands::revert_metadata(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "assets.review_metadata" => crate::metadata::commands::review_metadata(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "assets.merge_metadata" => {
            crate::collab::merge_metadata(state, auth, params_value, idempotency_key, request_id)
        }
        "jobs.list" => crate::jobs::list(state, auth, params_value),
        "collections.list" => crate::metadata::collections::list(state, auth, params_value),
        "collections.update" => crate::metadata::collections::update(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.field_policy.get" => crate::metadata::field_policy::get(state, params_value),
        "admin.field_policy.list" => crate::metadata::field_policy::list(state, params_value),
        "admin.field_policy.set" => crate::metadata::field_policy::set(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.tag_promotion.get" => crate::metadata::tag_promotion::get(state, params_value),
        "admin.tag_promotion.set" => crate::metadata::tag_promotion::set(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.tag_promotion.list" => crate::metadata::tag_promotion::list(state, params_value),
        "admin.tag_promotion.revert" => crate::metadata::tag_promotion::revert(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.controlled_terms.list" => {
            crate::metadata::controlled_terms::list(state, params_value)
        }
        "admin.controlled_terms.set" => crate::metadata::controlled_terms::set(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "admin.audit.read" => crate::access::audit_read::read(state, params_value),
        "assets.replace_content" => {
            crate::assets::replace_content(state, auth, params_value, idempotency_key, request_id)
        }
        "assets.trash" => crate::assets::lifecycle_batch(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
            crate::assets::LifecycleOp::Trash,
        ),
        "assets.restore" => crate::assets::lifecycle_batch(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
            crate::assets::LifecycleOp::Restore,
        ),
        "assets.set_frame_structure" => crate::assets::set_frame_structure(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "assets.merge_frame_structure" => crate::collab::merge_frame_structure(
            state,
            auth,
            params_value,
            idempotency_key,
            request_id,
        ),
        "assets.frame_structure.detect" => crate::assets::detect::detect(state, auth, params_value),
        "assets.move" => {
            crate::assets::move_assets(state, auth, params_value, idempotency_key, request_id)
        }
        "assets.restore_version" => {
            crate::assets::restore_version(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.upload_session.create" => {
            crate::import::upload::create(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.upload_session.list" => crate::import::upload::list(state, params_value),
        "admin.upload_session.put" => {
            crate::import::upload::put(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.upload_session.seal" => {
            crate::import::upload::seal(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.upload_session.cancel" => {
            crate::import::upload::cancel(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.retention.get" => crate::assets::retention::get(state, params_value),
        "admin.trash.list" => crate::assets::retention::trash_list(state, params_value),
        "admin.retention.set" => {
            crate::assets::retention::set(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.retention.purge" => {
            crate::assets::retention::purge(state, auth, params_value, idempotency_key, request_id)
        }
        "assets.export" => {
            crate::export::submit(state, auth, params_value, idempotency_key, request_id)
        }
        "deliveries.list" => crate::export::deliveries_list(state, auth, params_value),
        "deliveries.get" => crate::export::deliveries_get(state, auth, params_value),
        "assets.save_as" => {
            crate::save_as::submit(state, auth, params_value, idempotency_key, request_id)
        }
        "content.read" => crate::assets::content_read(state, auth, params_value),
        "content.formats" => crate::content::formats(state, auth, params_value),
        "content.inspect" => crate::content::inspect(state, auth, params_value),
        "content.units" => crate::content::units(state, auth, params_value),
        "content.read_unit" => crate::content::read_unit(state, auth, params_value),
        "content.preview" => crate::content::preview(state, auth, params_value),
        "content.audition" => crate::timed::audition(state, auth, params_value),
        "jobs.get" => crate::jobs::get(state, auth, params_value),
        "admin.analysis.provider.set" => {
            crate::analysis::provider_set(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.analysis.provider.list" => crate::analysis::provider_list(state, params_value),
        "admin.analysis.provider.remove" => {
            crate::analysis::provider_remove(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.analysis.settings.get" => crate::analysis::settings_get(state, params_value),
        "admin.analysis.settings.set" => {
            crate::analysis::settings_set(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.analysis.policy.get" => crate::analysis::policy_get(state, params_value),
        "admin.analysis.policy.list" => crate::analysis::policy_list(state, params_value),
        "admin.analysis.policy.set" => {
            crate::analysis::policy_set(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.analysis.batch.preview" => crate::analysis::batch_preview(state, params_value),
        "admin.analysis.batch.submit" => {
            crate::analysis::batch_submit(state, auth, params_value, idempotency_key, request_id)
        }
        "analysis.coverage" => crate::analysis::coverage(state, auth, params_value),
        "admin.analysis.usage" => crate::analysis::usage(state, params_value),
        "admin.analysis.capabilities" => crate::analysis::capabilities(state, params_value),
        "admin.analysis.switch.preview" => crate::analysis::switch_preview(state, params_value),
        "admin.analysis.switch.submit" => {
            crate::analysis::switch_submit(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.analysis.switch.activate" => {
            crate::analysis::switch_activate(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.analysis.switch.rollback" => {
            crate::analysis::switch_rollback(state, auth, params_value, idempotency_key, request_id)
        }
        "admin.analysis.index.status" => crate::analysis::index_status(state, params_value),
        "admin.analysis.index.compare" => {
            crate::analysis::index_compare(state, auth, params_value, request_id)
        }
        _ => {
            let _ = channel;
            (
                Err(
                    ApiError::new(ErrorCode::Internal, "method is not implemented")
                        .with_detail("reason", "not_implemented")
                        .with_detail("method", method),
                ),
                false,
            )
        }
    }
}

fn dispatch_admin_shutdown(state: &CoreState, params_value: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(params_value, &[], "shutdown params")?;
    let _: shiori_api::EmptyParams = crate::process::params::deserialize(params_value)?;
    state.shutdown.request();
    serde_json::to_value(ShutdownResult {
        shutting_down: true,
    })
    .map_err(|error| crate::storage::db::internal_error("encode", error))
}

fn session_info(auth: &AuthContext) -> Result<Value, ApiError> {
    let result = match auth {
        AuthContext::Admin => SessionWhoAmIResult {
            is_admin: true,
            principal: auth.principal(),
            effective_tier: None,
            session: None,
        },
        AuthContext::Session(row) => SessionWhoAmIResult {
            is_admin: false,
            principal: row.principal.clone(),
            effective_tier: Some(row.tier),
            session: Some(row.info_at(now_epoch())),
        },
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("encode", error))
}

struct EventsPage {
    events: Vec<Event>,
    next_seq: u64,
    latest_seq: u64,
    oldest_available_seq: u64,
    has_more: bool,
    gap: bool,
    stream_epoch: u64,
    access_generation: u64,
}

fn parse_events_bounds(
    object: &Map<String, Value>,
    after_seq: u64,
    limit: Option<u32>,
    method: &str,
) -> Result<(u64, u32), ApiError> {
    let limit = match limit {
        None => shiori_api::DEFAULT_EVENTS_LIMIT,
        Some(raw) => {
            if raw == 0 || raw > shiori_api::MAX_EVENTS_LIMIT {
                return Err(crate::process::params::invalid_params(
                    "limit must be between 1 and 500",
                )
                .with_detail("field", "limit")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", shiori_api::MAX_EVENTS_LIMIT));
            }
            raw
        }
    };
    let _ = (object, method);
    Ok((after_seq, limit))
}

fn read_events_page(
    state: &CoreState,
    auth: &AuthContext,
    after_seq: u64,
    limit: u32,
) -> Result<EventsPage, ApiError> {
    let conn = state.db.lock();
    if let Some(row) = auth.session() {
        recheck_session(&conn, state.library_id(), Some(row.session_id.as_str()))?;
    }
    let scope = if auth.is_admin() {
        crate::access::AccessScope::admin()
    } else {
        crate::access::AccessScope::load(&conn, auth)?
    };
    let stream_epoch = crate::storage::store::event_stream_epoch(&conn)?;
    let access_generation = crate::storage::store::access_generation(&conn)?;
    let (latest_db, oldest, latest_setting) = {
        let (latest_db, oldest) = crate::storage::db::map_db(
            "events bounds",
            conn.query_row(
                "SELECT COALESCE(MAX(seq), 0), COALESCE(MIN(seq), 0) FROM events",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            ),
        )?;
        let latest_setting = crate::storage::store::get_setting(&conn, "event_latest_seq")?
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        (
            latest_db.max(0) as u64,
            oldest.max(0) as u64,
            latest_setting,
        )
    };
    let latest = latest_db.max(latest_setting);
    if latest == 0 {
        return Ok(EventsPage {
            events: Vec::new(),
            next_seq: after_seq,
            latest_seq: 0,
            oldest_available_seq: 0,
            has_more: false,
            gap: false,
            stream_epoch,
            access_generation,
        });
    }
    let gap = after_seq < latest && (oldest == 0 || after_seq.saturating_add(1) < oldest);
    let start = if gap && oldest > 0 {
        oldest
    } else {
        after_seq.saturating_add(1)
    };
    let mut events: Vec<Event> = Vec::with_capacity(limit.min(64) as usize);
    let mut last_scanned_seq = after_seq;
    let mut has_more = false;
    if oldest > 0 && start <= latest {
        const EVENT_SCAN_CHUNK: u32 = 256;
        let mut next_scan = start;
        'scan: loop {
            let chunk = {
                let mut statement = crate::storage::db::map_db(
                    "events query prepare",
                    conn.prepare(
                        "SELECT seq, event_type, at, data_json FROM events
                         WHERE seq >= ?1 ORDER BY seq ASC LIMIT ?2",
                    ),
                )?;
                let mapped = statement
                    .query_map(params![next_scan as i64, EVENT_SCAN_CHUNK], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    })
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
                crate::storage::db::map_db("events query", mapped)?
            };
            let chunk_len = chunk.len();
            if chunk_len == 0 {
                break;
            }
            for (seq, event_type, at, data_json) in chunk {
                let seq_u = (seq.max(0)) as u64;
                next_scan = seq_u.saturating_add(1);
                if seq < 0 {
                    continue;
                }
                last_scanned_seq = seq_u;
                let data = serde_json::from_str::<Value>(&data_json).unwrap_or_else(|error| {
                    crate::process::log::error(
                        "event_data_decode_failed",
                        &[
                            ("seq", Value::from(seq)),
                            ("detail", Value::String(error.to_string())),
                        ],
                    );
                    Value::Object(Map::new())
                });
                let mut event = Event {
                    seq: seq_u,
                    event_type,
                    at,
                    data,
                };
                if !event_visible_for_access(&conn, auth, &scope, &mut event)? {
                    continue;
                }
                if events.len() >= limit as usize {
                    has_more = true;
                    break 'scan;
                }
                events.push(event);
            }
            if chunk_len < EVENT_SCAN_CHUNK as usize {
                break;
            }
        }
    }
    // When the page is full we only set has_more after finding another
    // visible event; hidden rows never create a phantom extra page.
    let next_seq = if has_more {
        events.last().map(|event| event.seq).unwrap_or(after_seq)
    } else {
        last_scanned_seq.max(after_seq)
    };
    Ok(EventsPage {
        events,
        next_seq,
        latest_seq: latest,
        oldest_available_seq: oldest,
        has_more,
        gap,
        stream_epoch,
        access_generation,
    })
}

fn parse_events_after_seq(
    object: &Map<String, Value>,
    limit: &mut Option<u32>,
) -> Result<u64, ApiError> {
    let after_seq = crate::process::params::optional_u64(object, "after_seq")?.unwrap_or(0);
    *limit = match object.get("limit") {
        None => None,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(
                    crate::process::params::invalid_params("limit must be an integer")
                        .with_detail("field", "limit")
                        .with_detail("reason", "invalid_type"),
                );
            };
            if raw == 0 || raw > shiori_api::MAX_EVENTS_LIMIT as u64 {
                return Err(crate::process::params::invalid_params(
                    "limit must be between 1 and 500",
                )
                .with_detail("field", "limit")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", shiori_api::MAX_EVENTS_LIMIT));
            }
            Some(raw as u32)
        }
    };
    Ok(after_seq)
}

fn events_read(
    state: &CoreState,
    auth: &AuthContext,
    params_value: &Value,
) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        params_value,
        &["after_seq", "limit"],
        "events.read params",
    )?;
    let object = params_value
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let mut limit = None;
    let after_seq = parse_events_after_seq(object, &mut limit)?;
    let _parsed: EventsReadParams = crate::process::params::deserialize(params_value)?;
    let (after_seq, limit) = parse_events_bounds(object, after_seq, limit, "events.read")?;
    let page = read_events_page(state, auth, after_seq, limit)?;
    let result = EventsReadResult {
        events: page.events,
        next_seq: page.next_seq,
        latest_seq: page.latest_seq,
        oldest_available_seq: page.oldest_available_seq,
        has_more: page.has_more,
        gap: page.gap,
        stream_epoch: page.stream_epoch,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("encode", error))
}

fn events_watch(
    state: &CoreState,
    auth: &AuthContext,
    params_value: &Value,
    peer_closed: Option<&dyn Fn() -> bool>,
) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        params_value,
        &["after_seq", "limit", "timeout_ms"],
        "events.watch params",
    )?;
    let object = params_value
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let mut limit = None;
    let after_seq = parse_events_after_seq(object, &mut limit)?;
    let timeout_ms = match object.get("timeout_ms") {
        None => shiori_api::DEFAULT_EVENTS_WATCH_TIMEOUT_MS,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(crate::process::params::invalid_params(
                    "timeout_ms must be a non-negative integer",
                )
                .with_detail("field", "timeout_ms")
                .with_detail("reason", "invalid_type"));
            };
            if raw > shiori_api::MAX_EVENTS_WATCH_TIMEOUT_MS {
                return Err(crate::process::params::invalid_params(
                    "timeout_ms must be between 0 and 30000",
                )
                .with_detail("field", "timeout_ms")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 0)
                .with_detail("max", shiori_api::MAX_EVENTS_WATCH_TIMEOUT_MS));
            }
            raw
        }
    };
    let _parsed: shiori_api::EventsWatchParams = crate::process::params::deserialize(params_value)?;
    let (_, limit) = parse_events_bounds(object, after_seq, limit, "events.watch")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut cursor = after_seq;
    let mut baseline_access: Option<u64> = None;
    loop {
        let observed = crate::storage::store::event_signal_generation();
        let page = read_events_page(state, auth, cursor, limit)?;
        if !page.events.is_empty() {
            let result = shiori_api::EventsWatchResult {
                events: page.events,
                next_seq: page.next_seq,
                latest_seq: page.latest_seq,
                oldest_available_seq: page.oldest_available_seq,
                has_more: page.has_more,
                gap: page.gap,
                stream_epoch: page.stream_epoch,
                timed_out: false,
            };
            return serde_json::to_value(&result)
                .map_err(|error| crate::storage::db::internal_error("encode", error));
        }
        if cursor < page.next_seq {
            cursor = page.next_seq;
        }
        let baseline = *baseline_access.get_or_insert(page.access_generation);
        let access_changed = baseline != page.access_generation;
        let done = timeout_ms == 0
            || std::time::Instant::now() >= deadline
            || state.shutdown.is_requested()
            || access_changed
            || peer_closed.is_some_and(|check| check());
        if done {
            let result = shiori_api::EventsWatchResult {
                events: Vec::new(),
                next_seq: cursor,
                latest_seq: page.latest_seq,
                oldest_available_seq: page.oldest_available_seq,
                has_more: false,
                gap: page.gap,
                stream_epoch: page.stream_epoch,
                timed_out: true,
            };
            return serde_json::to_value(&result)
                .map_err(|error| crate::storage::db::internal_error("encode", error));
        }
        if crate::storage::store::event_signal_generation() != observed {
            continue;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let wait = remaining.min(std::time::Duration::from_millis(250));
        if wait.is_zero() {
            continue;
        }
        crate::process::fault::watch_waiting();
        let _ = crate::storage::store::wait_for_event_change(observed, wait);
    }
}

fn event_field_readable(
    conn: &rusqlite::Connection,
    scope: &crate::access::AccessScope,
    asset_id: &str,
    field: &str,
) -> Result<bool, ApiError> {
    if scope.is_unrestricted() {
        return Ok(true);
    }
    scope.can_read_field_by_id(conn, asset_id, field)
}

fn job_visible_to_auth(
    conn: &rusqlite::Connection,
    auth: &AuthContext,
    job_id: &str,
) -> Result<bool, ApiError> {
    if auth.is_admin() {
        return Ok(true);
    }
    let row: Option<(String, Option<String>, i64)> = crate::storage::db::map_db(
        "event job visibility lookup",
        conn.query_row(
            "SELECT owner_kind, owner_session_id, library_visible FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)?)),
        )
        .optional(),
    )?;
    let Some((owner_kind, owner_session_id, library_visible)) = row else {
        return Ok(false);
    };
    if library_visible != 0 {
        return Ok(true);
    }
    let Some(session) = auth.session() else {
        return Ok(false);
    };
    Ok(owner_kind == "session" && owner_session_id.as_deref() == Some(session.session_id.as_str()))
}

fn filter_relation_array_for_access(
    conn: &rusqlite::Connection,
    scope: &crate::access::AccessScope,
    value: &Value,
) -> Result<Value, ApiError> {
    let Some(items) = value.as_array() else {
        return Ok(value.clone());
    };
    let mut visible = Vec::with_capacity(items.len());
    for item in items {
        let Some(asset_id) = item.get("asset_id").and_then(Value::as_str) else {
            continue;
        };
        if !scope.is_restricted() || scope.can_read_asset_by_id(conn, asset_id)? {
            visible.push(item.clone());
        }
    }
    Ok(Value::Array(visible))
}

fn filter_id_array_for_access(
    conn: &rusqlite::Connection,
    scope: &crate::access::AccessScope,
    value: &Value,
) -> Result<Value, ApiError> {
    let Some(items) = value.as_array() else {
        return Ok(value.clone());
    };
    let mut visible = Vec::with_capacity(items.len());
    for item in items {
        let Some(asset_id) = item.as_str() else {
            continue;
        };
        if !scope.is_restricted() || scope.can_read_asset_by_id(conn, asset_id)? {
            visible.push(Value::String(asset_id.to_string()));
        }
    }
    Ok(Value::Array(visible))
}

/// Filters one event by the caller's read scope. Access rule changes are
/// never exposed to data sessions; hidden asset/collection/delivery/job
/// references are dropped and field lists are trimmed to readable fields.
fn event_visible_for_access(
    conn: &rusqlite::Connection,
    auth: &AuthContext,
    scope: &crate::access::AccessScope,
    event: &mut Event,
) -> Result<bool, ApiError> {
    if !auth.is_admin() && event.event_type.starts_with("access.") {
        return Ok(false);
    }
    if scope.is_unrestricted() {
        return Ok(true);
    }
    let Some(object) = event.data.as_object() else {
        return Ok(true);
    };
    let mut object = object.clone();
    if let Some(Value::String(asset_id)) = object.get("asset_id").cloned() {
        if !scope.can_read_asset_by_id(conn, &asset_id)? {
            return Ok(false);
        }
        for key in ["changed_fields", "fields", "invalidated_fields"] {
            if let Some(Value::Array(items)) = object.get(key).cloned() {
                let had_items = !items.is_empty();
                let mut visible = Vec::with_capacity(items.len());
                for item in items {
                    let Some(field) = item.as_str() else {
                        continue;
                    };
                    if event_field_readable(conn, scope, &asset_id, field)? {
                        visible.push(Value::String(field.to_string()));
                    }
                }
                if had_items && visible.is_empty() {
                    return Ok(false);
                }
                object.insert(key.to_string(), Value::Array(visible));
            }
        }
        if event.event_type == "asset.metadata_merged"
            && let Some(Value::Array(items)) = object.get("decisions").cloned()
        {
            let had_items = !items.is_empty();
            let mut visible = Vec::with_capacity(items.len());
            for item in items {
                let Some(field) = item.get("field").and_then(Value::as_str) else {
                    continue;
                };
                if !event_field_readable(conn, scope, &asset_id, field)? {
                    continue;
                }
                let mut item = item.clone();
                if field == "relations"
                    && let Some(chosen) = item.get_mut("chosen_value")
                {
                    *chosen = filter_relation_array_for_access(conn, scope, chosen)?;
                }
                visible.push(item);
            }
            if had_items && visible.is_empty() {
                return Ok(false);
            }
            object.insert("decisions".to_string(), Value::Array(visible));
        }
    }
    if let Some(Value::String(source_asset_id)) = object.get("source_asset_id").cloned()
        && !scope.can_read_asset_by_id(conn, &source_asset_id)?
    {
        object.remove("source_asset_id");
        object.remove("source_version_id");
    }
    if event.event_type.starts_with("collection.") {
        if let Some(Value::String(collection_id)) = object.get("collection_id")
            && !scope.can_read_collection(collection_id)
        {
            return Ok(false);
        }
        for key in ["added", "removed"] {
            if let Some(value) = object.get(key).cloned() {
                let filtered = filter_id_array_for_access(conn, scope, &value)?;
                object.insert(key.to_string(), filtered);
            }
        }
    }
    if event.event_type.starts_with("export.")
        && let Some(Value::String(delivery_id)) = object.get("delivery_id")
        && !crate::export::event_delivery_visible(conn, auth, scope, delivery_id)?
    {
        return Ok(false);
    }
    if let Some(Value::String(job_id)) = object.get("job_id")
        && !job_visible_to_auth(conn, auth, job_id)?
    {
        return Ok(false);
    }
    event.data = Value::Object(object);
    Ok(true)
}

fn authenticate(
    state: &CoreState,
    channel: Channel,
    token: Option<String>,
    method: &str,
    request_id: &str,
) -> Result<AuthContext, ApiError> {
    match channel {
        Channel::Admin => {
            let Some(token) = token else {
                let error = ApiError::new(ErrorCode::Unauthenticated, "missing token")
                    .with_detail("reason", "missing_token");
                audit_auth_failure(state, channel, method, request_id, &error, None);
                return Err(error);
            };
            if constant_time_eq(token.as_bytes(), state.admin_token.as_bytes()) {
                Ok(AuthContext::Admin)
            } else {
                let error = ApiError::new(ErrorCode::Unauthenticated, "invalid token")
                    .with_detail("reason", "invalid_token");
                audit_auth_failure(state, channel, method, request_id, &error, None);
                Err(error)
            }
        }
        Channel::Data => {
            let Some(token) = token else {
                let error = ApiError::new(ErrorCode::Unauthenticated, "missing token")
                    .with_detail("reason", "missing_token");
                audit_auth_failure(state, channel, method, request_id, &error, None);
                return Err(error);
            };
            let token_hash = sha256_hex(&token);
            let row = {
                let conn = state.db.lock();
                crate::process::sessions::find_session_by_token_hash(&conn, &token_hash)?
            };
            let Some(row) = row else {
                let error = ApiError::new(ErrorCode::Unauthenticated, "invalid token")
                    .with_detail("reason", "invalid_token");
                audit_auth_failure(state, channel, method, request_id, &error, None);
                return Err(error);
            };
            if let Err(error) = validate_session(&row) {
                audit_auth_failure(state, channel, method, request_id, &error, Some(&row));
                return Err(error);
            }
            let mut row = row;
            if let Err(error) = crate::process::sessions::touch_last_used(state, &mut row) {
                crate::process::log::error(
                    "session_last_used_update_failed",
                    &[("detail", Value::String(error.to_string()))],
                );
            }
            Ok(AuthContext::Session(Box::new(row)))
        }
    }
}

fn validate_session(row: &SessionRow) -> Result<(), ApiError> {
    if row.revoked_at.is_some() {
        return Err(ApiError::new(ErrorCode::Unauthenticated, "session revoked")
            .with_detail("reason", "session_revoked"));
    }
    if row.is_expired_at(now_epoch()) {
        return Err(ApiError::new(ErrorCode::Unauthenticated, "session expired")
            .with_detail("reason", "session_expired"));
    }
    Ok(())
}

pub(crate) fn recheck_session(
    conn: &rusqlite::Connection,
    library_id: &str,
    session_id: Option<&str>,
) -> Result<(), ApiError> {
    let Some(id) = session_id else { return Ok(()) };
    let row = crate::process::sessions::find_session_by_id(conn, id)?.ok_or_else(|| {
        ApiError::new(ErrorCode::Unauthenticated, "invalid token")
            .with_detail("reason", "invalid_token")
    })?;
    validate_session(&row)?;
    if row.scope_library_id != library_id {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "session scope does not include this library",
        )
        .with_detail("reason", "scope_mismatch"));
    }
    Ok(())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Admin => "admin",
        Channel::Data => "data",
    }
}

fn audit_auth_failure(
    state: &CoreState,
    channel: Channel,
    method: &str,
    request_id: &str,
    error: &ApiError,
    session: Option<&SessionRow>,
) {
    let at = now_rfc3339();
    let reason = error.details.get("reason").cloned().unwrap_or(Value::Null);
    let record = AuditRecord {
        at: &at,
        principal_kind: session.map(principal_kind_name),
        principal_id: session.map(|row| row.principal.id.as_str()),
        session_id: session.map(|row| row.session_id.as_str()),
        adapter: session.map(|row| row.adapter.as_str()),
        request_id: Some(request_id),
        command: method,
        resource: Some("auth"),
        result: error.code.as_str(),
        error_code: Some(error.code.as_str()),
        detail: serde_json::json!({
            "channel": channel_name(channel),
            "reason": reason,
        }),
    };
    let conn = state.db.lock();
    if let Err(db_error) = crate::storage::store::insert_audit(&conn, &record) {
        crate::process::log::error(
            "audit_write_failed",
            &[
                ("context", Value::String("auth_failure".to_string())),
                ("detail", Value::String(db_error.to_string())),
            ],
        );
    }
}

fn principal_kind_name(row: &SessionRow) -> &'static str {
    match row.principal.kind {
        shiori_api::PrincipalKind::Ai => "ai",
        shiori_api::PrincipalKind::Human => "human",
    }
}

fn record_admin_audit(
    state: &CoreState,
    auth: &AuthContext,
    method: &str,
    params_value: &Value,
    request_id: &str,
    result: &Result<Value, ApiError>,
) {
    let at = now_rfc3339();
    let (result_text, error_code, detail) = match result {
        Ok(value) => {
            // Reading the audit log is itself audited, but only by what was
            // asked and how much came back, never by a copy of the events.
            if method == "admin.audit.read" {
                (
                    "ok".to_string(),
                    None,
                    audit_read_detail(params_value, value),
                )
            } else {
                let mut detail = Map::new();
                detail.insert(
                    "channel".to_string(),
                    Value::String(channel_name(Channel::Admin).to_string()),
                );
                if let Some(tier) = value
                    .get("session")
                    .and_then(|session| session.get("tier"))
                    .and_then(Value::as_str)
                {
                    detail.insert("tier".to_string(), Value::String(tier.to_string()));
                }
                (("ok".to_string()), None, Value::Object(detail))
            }
        }
        Err(error) => {
            let mut detail = Map::new();
            detail.insert(
                "channel".to_string(),
                Value::String(channel_name(Channel::Admin).to_string()),
            );
            if let Some(reason) = error.details.get("reason") {
                detail.insert("reason".to_string(), reason.clone());
            }
            (
                error.code.as_str().to_string(),
                Some(error.code.as_str()),
                Value::Object(detail),
            )
        }
    };
    let resource = audit_resource(method, params_value, result);
    let target_session_id = target_session_id(method, params_value, result);
    let record = AuditRecord {
        at: &at,
        principal_kind: Some("human"),
        principal_id: Some(crate::process::sessions::ADMIN_PRINCIPAL_ID),
        session_id: target_session_id
            .as_deref()
            .or_else(|| auth.session().map(|row| row.session_id.as_str())),
        adapter: auth.session().map(|row| row.adapter.as_str()),
        request_id: Some(request_id),
        command: method,
        resource: resource.as_deref(),
        result: &result_text,
        error_code,
        detail,
    };
    let conn = state.db.lock();
    if let Err(db_error) = crate::storage::store::insert_audit(&conn, &record) {
        crate::process::log::error(
            "audit_write_failed",
            &[
                ("context", Value::String("admin_request".to_string())),
                ("command", Value::String(method.to_string())),
                ("detail", Value::String(db_error.to_string())),
            ],
        );
    }
}

fn audit_read_detail(params_value: &Value, value: &Value) -> Value {
    let mut detail = Map::new();
    for key in [
        "after_seq",
        "limit",
        "asset_id",
        "session_id",
        "command",
        "result",
    ] {
        if let Some(filter) = params_value.get(key) {
            detail.insert(key.to_string(), filter.clone());
        }
    }
    let returned = value
        .get("events")
        .and_then(Value::as_array)
        .map(|events| events.len() as u64)
        .unwrap_or(0);
    detail.insert("returned".to_string(), Value::from(returned));
    Value::Object(detail)
}

fn target_session_id(
    method: &str,
    params_value: &Value,
    result: &Result<Value, ApiError>,
) -> Option<String> {
    if method == "admin.audit.read" {
        return None;
    }
    if let Some(session_id) = params_value
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        return Some(session_id.to_string());
    }
    if let Ok(value) = result
        && let Some(session_id) = value
            .get("session")
            .and_then(|session| session.get("session_id"))
            .and_then(Value::as_str)
    {
        return Some(session_id.to_string());
    }
    None
}

fn audit_resource(
    method: &str,
    params_value: &Value,
    result: &Result<Value, ApiError>,
) -> Option<String> {
    if method == "admin.audit.read" {
        return None;
    }
    if let Some(session_id) = params_value
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        return Some(format!("session:{session_id}"));
    }
    if let Ok(value) = result
        && let Some(session_id) = value
            .get("session")
            .and_then(|session| session.get("session_id"))
            .and_then(Value::as_str)
    {
        return Some(format!("session:{session_id}"));
    }
    match method {
        "admin.session.list" => Some("sessions".to_string()),
        "admin.server.info" | "admin.shutdown" => Some("server".to_string()),
        _ => None,
    }
}
