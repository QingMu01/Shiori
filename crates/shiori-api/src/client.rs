//! Synchronous NDJSON client for the Core API.
//!
//! This crate never opens the library directory or database; it only talks to
//! the runtime endpoints over a local socket or named pipe.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{ApiError, ErrorCode};
use crate::methods::*;
use crate::model::*;
use crate::protocol::{
    ApiRequest, ApiResponse, EmptyParams, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, PROTOCOL_VERSION,
};

#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    Protocol(String),
    FrameTooLarge { size: usize, max: usize },
    Api(ApiError),
}

impl ClientError {
    pub fn error_code(&self) -> Option<ErrorCode> {
        match self {
            ClientError::Api(error) => Some(error.code),
            _ => None,
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Io(error) => write!(f, "transport error: {error}"),
            ClientError::Protocol(message) => write!(f, "protocol error: {message}"),
            ClientError::FrameTooLarge { size, max } => {
                write!(f, "frame of {size} bytes exceeds limit of {max} bytes")
            }
            ClientError::Api(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ClientError::Io(error) => Some(error),
            ClientError::Api(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        ClientError::Io(error)
    }
}

impl From<ApiError> for ClientError {
    fn from(error: ApiError) -> Self {
        ClientError::Api(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Data,
    Admin,
}

/// Default timeout for establishing a TCP Core connection. Request/response
/// reads stay untimed because long-running admin commands can take minutes.
pub const TCP_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(unix)]
type LocalTransport = std::os::unix::net::UnixStream;

#[cfg(windows)]
type LocalTransport = win::PipeStream;

enum Transport {
    Local(LocalTransport),
    Tcp(std::net::TcpStream),
}

impl io::Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Local(stream) => stream.read(buf),
            Transport::Tcp(stream) => stream.read(buf),
        }
    }
}

impl io::Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Local(stream) => stream.write(buf),
            Transport::Tcp(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Transport::Local(stream) => stream.flush(),
            Transport::Tcp(stream) => stream.flush(),
        }
    }
}

impl ApiClient {
    pub fn connect_data(runtime_dir: &Path, token: impl Into<String>) -> Result<Self, ClientError> {
        let transport = Transport::Local(connect_transport(runtime_dir, Channel::Data)?);
        Ok(Self::from_parts(transport, token.into(), Channel::Data))
    }

    /// Data connection that sends no token; only `session.open` is allowed.
    pub fn connect_data_public(runtime_dir: &Path) -> Result<Self, ClientError> {
        let transport = Transport::Local(connect_transport(runtime_dir, Channel::Data)?);
        Ok(Self::from_parts(transport, String::new(), Channel::Data))
    }

    pub fn connect_admin(runtime_dir: &Path) -> Result<Self, ClientError> {
        let token = read_admin_token(runtime_dir)?;
        let transport = Transport::Local(connect_transport(runtime_dir, Channel::Admin)?);
        Ok(Self::from_parts(transport, token, Channel::Admin))
    }

    /// Admin connection over a local endpoint with an explicit token.
    pub fn connect_admin_with_token(
        runtime_dir: &Path,
        token: impl Into<String>,
    ) -> Result<Self, ClientError> {
        let transport = Transport::Local(connect_transport(runtime_dir, Channel::Admin)?);
        Ok(Self::from_parts(transport, token.into(), Channel::Admin))
    }

    /// Data TCP connection carrying a session token.
    pub fn connect_data_tcp(addr: &str, token: impl Into<String>) -> Result<Self, ClientError> {
        let transport = Transport::Tcp(connect_tcp(addr)?);
        Ok(Self::from_parts(transport, token.into(), Channel::Data))
    }

    /// Data TCP connection that sends no token; only `session.open` is allowed.
    pub fn connect_data_tcp_public(addr: &str) -> Result<Self, ClientError> {
        let transport = Transport::Tcp(connect_tcp(addr)?);
        Ok(Self::from_parts(transport, String::new(), Channel::Data))
    }

    /// Admin TCP connection with an explicit admin token.
    pub fn connect_admin_tcp(addr: &str, token: impl Into<String>) -> Result<Self, ClientError> {
        let transport = Transport::Tcp(connect_tcp(addr)?);
        Ok(Self::from_parts(transport, token.into(), Channel::Admin))
    }

    fn from_parts(transport: Transport, token: String, channel: Channel) -> Self {
        Self {
            transport,
            token,
            channel,
            next_id: AtomicU64::new(1),
        }
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    /// Call a method with serializable params and deserialize its typed result.
    pub fn call<P: Serialize, R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &P,
    ) -> Result<R, ClientError> {
        self.call_with_key(method, params, None)
    }

    /// Call a state-changing method with an optional idempotency key.
    pub fn call_with_key<P: Serialize, R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &P,
        idempotency_key: Option<&str>,
    ) -> Result<R, ClientError> {
        let value = serde_json::to_value(params)
            .map_err(|error| ClientError::Protocol(format!("failed to encode params: {error}")))?;
        let result = self.call_value(method, value, idempotency_key)?;
        serde_json::from_value(result)
            .map_err(|error| ClientError::Protocol(format!("failed to decode result: {error}")))
    }

    /// Call a method with raw JSON params.
    pub fn call_value(
        &mut self,
        method: &str,
        params: Value,
        idempotency_key: Option<&str>,
    ) -> Result<Value, ClientError> {
        let id = format!(
            "req-{}-{}",
            std::process::id(),
            self.next_id.fetch_add(1, Ordering::Relaxed)
        );
        let token = (!self.token.is_empty()).then_some(self.token.clone());
        let mut request = ApiRequest::new(id.clone(), method, params, token);
        if let Some(key) = idempotency_key {
            request = request.with_idempotency_key(key);
        }
        let mut frame = serde_json::to_vec(&request)
            .map_err(|error| ClientError::Protocol(format!("failed to encode request: {error}")))?;
        frame.push(b'\n');
        if frame.len() > MAX_REQUEST_BYTES {
            return Err(ClientError::FrameTooLarge {
                size: frame.len(),
                max: MAX_REQUEST_BYTES,
            });
        }
        self.transport.write_all(&frame)?;
        self.transport.flush()?;

        let response_frame = self.read_frame(MAX_RESPONSE_BYTES)?;
        let response: ApiResponse = serde_json::from_slice(&response_frame).map_err(|error| {
            ClientError::Protocol(format!("invalid response envelope: {error}"))
        })?;
        if response.protocol_version != PROTOCOL_VERSION {
            return Err(ClientError::Protocol(format!(
                "unsupported protocol version: {}",
                response.protocol_version
            )));
        }
        if response.id.as_deref() != Some(id.as_str()) {
            return Err(ClientError::Protocol(format!(
                "response id {:?} does not match request id {id}",
                response.id
            )));
        }
        match response.into_result() {
            Ok(value) => Ok(value),
            Err(error) => Err(ClientError::Api(error)),
        }
    }

    fn read_frame(&mut self, max: usize) -> Result<Vec<u8>, ClientError> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let read = self.transport.read(&mut chunk)?;
            if read == 0 {
                if buffer.is_empty() {
                    return Err(ClientError::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "connection closed before response frame",
                    )));
                }
                return Err(ClientError::Protocol(
                    "response frame ended without newline".to_string(),
                ));
            }
            let start = buffer.len();
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.len() > max {
                return Err(ClientError::FrameTooLarge {
                    size: buffer.len(),
                    max,
                });
            }
            if let Some(offset) = buffer[start..].iter().position(|byte| *byte == b'\n') {
                let end = start + offset;
                if end + 1 != buffer.len() {
                    return Err(ClientError::Protocol(
                        "unexpected data after response frame".to_string(),
                    ));
                }
                buffer.truncate(end);
                return Ok(buffer);
            }
        }
    }
}

pub struct ApiClient {
    transport: Transport,
    token: String,
    channel: Channel,
    next_id: AtomicU64,
}

/// Typed convenience wrappers around the contract methods.
impl ApiClient {
    pub fn server_info(&mut self) -> Result<ServerInfo, ClientError> {
        self.call("server.info", &EmptyParams {})
    }

    pub fn session_info(&mut self) -> Result<SessionWhoAmIResult, ClientError> {
        self.call("session.info", &EmptyParams {})
    }

    pub fn session_capabilities(&mut self) -> Result<SessionCapabilities, ClientError> {
        self.call("session.capabilities", &EmptyParams {})
    }

    pub fn candidates_create(
        &mut self,
        params: &CandidatesCreateParams,
        idempotency_key: Option<&str>,
    ) -> Result<CandidateSetView, ClientError> {
        self.call_with_key("candidates.create", params, idempotency_key)
    }

    pub fn candidates_get(
        &mut self,
        params: &CandidatesGetParams,
    ) -> Result<CandidateSetView, ClientError> {
        self.call("candidates.get", params)
    }

    pub fn candidates_update(
        &mut self,
        params: &CandidatesUpdateParams,
        idempotency_key: Option<&str>,
    ) -> Result<CandidateSetView, ClientError> {
        self.call_with_key("candidates.update", params, idempotency_key)
    }

    pub fn candidates_delete(
        &mut self,
        params: &CandidatesDeleteParams,
        idempotency_key: Option<&str>,
    ) -> Result<CandidateDeleteResult, ClientError> {
        self.call_with_key("candidates.delete", params, idempotency_key)
    }

    pub fn candidates_list(
        &mut self,
        params: &CandidatesListParams,
    ) -> Result<CandidateSetListResult, ClientError> {
        self.call("candidates.list", params)
    }

    pub fn candidates_preview(
        &mut self,
        params: &CandidatesPreviewParams,
    ) -> Result<CandidatesPreviewResult, ClientError> {
        self.call("candidates.preview", params)
    }

    pub fn candidates_update_metadata(
        &mut self,
        params: &CandidatesUpdateMetadataParams,
        idempotency_key: Option<&str>,
    ) -> Result<CandidateUpdateMetadataResult, ClientError> {
        self.call_with_key("candidates.update_metadata", params, idempotency_key)
    }

    pub fn assets_find_similar(
        &mut self,
        params: &FindSimilarParams,
    ) -> Result<FindSimilarResult, ClientError> {
        self.call("assets.find_similar", params)
    }

    pub fn admin_server_info(&mut self) -> Result<AdminServerInfo, ClientError> {
        self.call("admin.server.info", &EmptyParams {})
    }

    pub fn admin_shutdown(&mut self) -> Result<ShutdownResult, ClientError> {
        self.call("admin.shutdown", &EmptyParams {})
    }

    pub fn admin_session_issue(
        &mut self,
        params: &IssueSessionParams,
    ) -> Result<IssueSessionResult, ClientError> {
        self.call("admin.session.issue", params)
    }

    pub fn session_open(
        &mut self,
        params: &OpenSessionParams,
    ) -> Result<IssueSessionResult, ClientError> {
        self.call("session.open", params)
    }

    pub fn open_session(
        runtime_dir: &Path,
        params: &OpenSessionParams,
    ) -> Result<IssueSessionResult, ClientError> {
        let mut client = Self::connect_data_public(runtime_dir)?;
        client.session_open(params)
    }

    pub fn admin_session_list(
        &mut self,
        params: &SessionListParams,
    ) -> Result<SessionListResult, ClientError> {
        self.call("admin.session.list", params)
    }

    pub fn admin_session_refresh(
        &mut self,
        params: &RefreshSessionParams,
        idempotency_key: Option<&str>,
    ) -> Result<SessionResult, ClientError> {
        self.call_with_key("admin.session.refresh", params, idempotency_key)
    }

    pub fn admin_session_set_tier(
        &mut self,
        params: &SetTierParams,
        idempotency_key: Option<&str>,
    ) -> Result<SessionResult, ClientError> {
        self.call_with_key("admin.session.set_tier", params, idempotency_key)
    }

    pub fn admin_session_revoke(
        &mut self,
        params: &RevokeSessionParams,
        idempotency_key: Option<&str>,
    ) -> Result<RevokeSessionResult, ClientError> {
        self.call_with_key("admin.session.revoke", params, idempotency_key)
    }

    pub fn admin_import_root_add(
        &mut self,
        params: &AddImportRootParams,
        idempotency_key: Option<&str>,
    ) -> Result<AddImportRootResult, ClientError> {
        self.call_with_key("admin.import_root.add", params, idempotency_key)
    }

    pub fn admin_import_root_list(&mut self) -> Result<ListImportRootsResult, ClientError> {
        self.call("admin.import_root.list", &EmptyParams {})
    }

    pub fn admin_import_root_remove(
        &mut self,
        params: &RemoveImportRootParams,
        idempotency_key: Option<&str>,
    ) -> Result<RemoveImportRootResult, ClientError> {
        self.call_with_key("admin.import_root.remove", params, idempotency_key)
    }

    pub fn admin_maintenance_gc(
        &mut self,
        params: &GcParams,
        idempotency_key: Option<&str>,
    ) -> Result<GcResult, ClientError> {
        self.call_with_key("admin.maintenance.gc", params, idempotency_key)
    }

    pub fn admin_maintenance_pause_derived(
        &mut self,
        idempotency_key: Option<&str>,
    ) -> Result<DerivedMaintenanceResult, ClientError> {
        self.call_with_key(
            "admin.maintenance.pause_derived",
            &EmptyParams {},
            idempotency_key,
        )
    }

    pub fn admin_maintenance_resume_derived(
        &mut self,
        idempotency_key: Option<&str>,
    ) -> Result<DerivedMaintenanceResult, ClientError> {
        self.call_with_key(
            "admin.maintenance.resume_derived",
            &EmptyParams {},
            idempotency_key,
        )
    }

    pub fn admin_maintenance_pause_index(
        &mut self,
        idempotency_key: Option<&str>,
    ) -> Result<IndexMaintenanceResult, ClientError> {
        self.call_with_key(
            "admin.maintenance.pause_index",
            &EmptyParams {},
            idempotency_key,
        )
    }

    pub fn admin_maintenance_resume_index(
        &mut self,
        idempotency_key: Option<&str>,
    ) -> Result<IndexMaintenanceResult, ClientError> {
        self.call_with_key(
            "admin.maintenance.resume_index",
            &EmptyParams {},
            idempotency_key,
        )
    }

    pub fn events_read(
        &mut self,
        params: &EventsReadParams,
    ) -> Result<EventsReadResult, ClientError> {
        self.call("events.read", params)
    }

    pub fn events_watch(
        &mut self,
        params: &EventsWatchParams,
    ) -> Result<EventsWatchResult, ClientError> {
        self.call("events.watch", params)
    }

    pub fn admin_conflict_decisions_list(
        &mut self,
        params: &ConflictDecisionListParams,
    ) -> Result<ConflictDecisionListResult, ClientError> {
        self.call("admin.conflict_decisions.list", params)
    }

    pub fn assets_import_plan(
        &mut self,
        params: &ImportPlanParams,
        idempotency_key: Option<&str>,
    ) -> Result<ImportPlanResult, ClientError> {
        self.call_with_key("assets.import.plan", params, idempotency_key)
    }

    pub fn assets_import_commit(
        &mut self,
        params: &ImportCommitParams,
        idempotency_key: Option<&str>,
    ) -> Result<ImportCommitResult, ClientError> {
        self.call_with_key("assets.import.commit", params, idempotency_key)
    }

    pub fn assets_get(&mut self, params: &AssetsGetParams) -> Result<AssetsGetResult, ClientError> {
        self.call("assets.get", params)
    }

    pub fn assets_update_metadata(
        &mut self,
        params: &UpdateMetadataParams,
        idempotency_key: Option<&str>,
    ) -> Result<UpdateMetadataResult, ClientError> {
        self.call_with_key("assets.update_metadata", params, idempotency_key)
    }

    pub fn assets_revert_metadata(
        &mut self,
        params: &RevertMetadataParams,
        idempotency_key: Option<&str>,
    ) -> Result<UpdateMetadataResult, ClientError> {
        self.call_with_key("assets.revert_metadata", params, idempotency_key)
    }

    pub fn assets_review_metadata(
        &mut self,
        params: &ReviewMetadataParams,
        idempotency_key: Option<&str>,
    ) -> Result<ReviewMetadataResult, ClientError> {
        self.call_with_key("assets.review_metadata", params, idempotency_key)
    }

    pub fn assets_merge_metadata(
        &mut self,
        params: &MetadataMergeParams,
        idempotency_key: Option<&str>,
    ) -> Result<MetadataMergeResult, ClientError> {
        self.call_with_key("assets.merge_metadata", params, idempotency_key)
    }

    pub fn collections_list(
        &mut self,
        params: &CollectionsListParams,
    ) -> Result<CollectionsListResult, ClientError> {
        self.call("collections.list", params)
    }

    pub fn collections_update(
        &mut self,
        params: &CollectionsUpdateParams,
        idempotency_key: Option<&str>,
    ) -> Result<CollectionsUpdateResult, ClientError> {
        self.call_with_key("collections.update", params, idempotency_key)
    }

    pub fn assets_replace_content(
        &mut self,
        params: &ReplaceContentParams,
        idempotency_key: Option<&str>,
    ) -> Result<ReplaceContentResult, ClientError> {
        self.call_with_key("assets.replace_content", params, idempotency_key)
    }

    pub fn assets_trash(
        &mut self,
        params: &TrashParams,
        idempotency_key: Option<&str>,
    ) -> Result<LifecycleBatchResult, ClientError> {
        self.call_with_key("assets.trash", params, idempotency_key)
    }

    pub fn assets_restore(
        &mut self,
        params: &RestoreParams,
        idempotency_key: Option<&str>,
    ) -> Result<LifecycleBatchResult, ClientError> {
        self.call_with_key("assets.restore", params, idempotency_key)
    }

    pub fn assets_set_frame_structure(
        &mut self,
        params: &SetFrameStructureParams,
        idempotency_key: Option<&str>,
    ) -> Result<SetFrameStructureResult, ClientError> {
        self.call_with_key("assets.set_frame_structure", params, idempotency_key)
    }

    pub fn assets_merge_frame_structure(
        &mut self,
        params: &FrameStructureMergeParams,
        idempotency_key: Option<&str>,
    ) -> Result<FrameStructureMergeResult, ClientError> {
        self.call_with_key("assets.merge_frame_structure", params, idempotency_key)
    }

    pub fn assets_frame_structure_detect(
        &mut self,
        params: &DetectFrameStructureParams,
    ) -> Result<DetectFrameStructureResult, ClientError> {
        self.call("assets.frame_structure.detect", params)
    }

    pub fn assets_move(
        &mut self,
        params: &MoveAssetsParams,
        idempotency_key: Option<&str>,
    ) -> Result<MoveAssetsResult, ClientError> {
        self.call_with_key("assets.move", params, idempotency_key)
    }

    pub fn assets_restore_version(
        &mut self,
        params: &RestoreVersionParams,
        idempotency_key: Option<&str>,
    ) -> Result<RestoreVersionResult, ClientError> {
        self.call_with_key("assets.restore_version", params, idempotency_key)
    }

    pub fn admin_upload_session_create(
        &mut self,
        params: &CreateUploadSessionParams,
        idempotency_key: Option<&str>,
    ) -> Result<CreateUploadSessionResult, ClientError> {
        self.call_with_key("admin.upload_session.create", params, idempotency_key)
    }

    pub fn admin_upload_session_list(
        &mut self,
        params: &ListUploadSessionsParams,
    ) -> Result<ListUploadSessionsResult, ClientError> {
        self.call("admin.upload_session.list", params)
    }

    pub fn admin_upload_session_put(
        &mut self,
        params: &UploadPutParams,
        idempotency_key: Option<&str>,
    ) -> Result<UploadPutResult, ClientError> {
        self.call_with_key("admin.upload_session.put", params, idempotency_key)
    }

    pub fn admin_upload_session_seal(
        &mut self,
        params: &UploadSealParams,
        idempotency_key: Option<&str>,
    ) -> Result<UploadSealResult, ClientError> {
        self.call_with_key("admin.upload_session.seal", params, idempotency_key)
    }

    pub fn admin_upload_session_cancel(
        &mut self,
        params: &UploadCancelParams,
        idempotency_key: Option<&str>,
    ) -> Result<UploadCancelResult, ClientError> {
        self.call_with_key("admin.upload_session.cancel", params, idempotency_key)
    }

    pub fn admin_retention_get(&mut self) -> Result<RetentionPolicy, ClientError> {
        self.call("admin.retention.get", &EmptyParams {})
    }

    pub fn admin_retention_set(
        &mut self,
        params: &SetRetentionPolicyParams,
        idempotency_key: Option<&str>,
    ) -> Result<RetentionPolicy, ClientError> {
        self.call_with_key("admin.retention.set", params, idempotency_key)
    }

    pub fn admin_retention_purge(
        &mut self,
        params: &PurgeRetentionParams,
        idempotency_key: Option<&str>,
    ) -> Result<PurgeBatchResult, ClientError> {
        self.call_with_key("admin.retention.purge", params, idempotency_key)
    }

    pub fn admin_trash_list(
        &mut self,
        params: &TrashListParams,
    ) -> Result<TrashListResult, ClientError> {
        self.call("admin.trash.list", params)
    }

    pub fn assets_search(&mut self, params: &SearchParams) -> Result<SearchResult, ClientError> {
        self.call("assets.search", params)
    }

    pub fn facets_list(
        &mut self,
        params: &FacetsListParams,
    ) -> Result<FacetsListResult, ClientError> {
        self.call("facets.list", params)
    }

    pub fn previews_get(
        &mut self,
        params: &PreviewsGetParams,
    ) -> Result<PreviewManifest, ClientError> {
        self.call("previews.get", params)
    }

    pub fn previews_read(
        &mut self,
        params: &PreviewReadParams,
    ) -> Result<PreviewReadResult, ClientError> {
        self.call("previews.read", params)
    }

    pub fn previews_timed(
        &mut self,
        params: &PreviewsTimedParams,
    ) -> Result<PreviewsTimedResult, ClientError> {
        self.call("previews.timed", params)
    }

    pub fn previews_model(
        &mut self,
        params: &PreviewsModelParams,
    ) -> Result<PreviewsModelResult, ClientError> {
        self.call("previews.model", params)
    }

    pub fn content_read(
        &mut self,
        params: &ContentReadParams,
    ) -> Result<ContentReadResult, ClientError> {
        self.call("content.read", params)
    }

    pub fn content_formats(&mut self) -> Result<ContentFormatsResult, ClientError> {
        self.call("content.formats", &EmptyParams::default())
    }

    pub fn content_inspect(
        &mut self,
        params: &ContentInspectParams,
    ) -> Result<ContentInspectResult, ClientError> {
        self.call("content.inspect", params)
    }

    pub fn content_units(
        &mut self,
        params: &ContentUnitsParams,
    ) -> Result<ContentUnitsPage, ClientError> {
        self.call("content.units", params)
    }

    pub fn content_read_unit(
        &mut self,
        params: &ContentReadUnitParams,
    ) -> Result<ContentReadUnitResult, ClientError> {
        self.call("content.read_unit", params)
    }

    pub fn content_preview(
        &mut self,
        params: &ContentPreviewParams,
    ) -> Result<ContentPreviewResult, ClientError> {
        self.call("content.preview", params)
    }

    pub fn content_audition(
        &mut self,
        params: &ContentAuditionParams,
    ) -> Result<ContentAuditionResult, ClientError> {
        self.call("content.audition", params)
    }

    pub fn jobs_get(&mut self, params: &GetJobParams) -> Result<JobView, ClientError> {
        self.call("jobs.get", params)
    }

    pub fn jobs_cancel(
        &mut self,
        params: &CancelJobParams,
    ) -> Result<JobCancelResult, ClientError> {
        self.call("jobs.cancel", params)
    }

    pub fn jobs_list(&mut self, params: &JobsListParams) -> Result<JobsListResult, ClientError> {
        self.call("jobs.list", params)
    }

    pub fn analysis_provider_set(
        &mut self,
        params: &SetAnalysisProviderParams,
        idempotency_key: Option<&str>,
    ) -> Result<SetAnalysisProviderResult, ClientError> {
        self.call_with_key("admin.analysis.provider.set", params, idempotency_key)
    }

    pub fn analysis_provider_list(&mut self) -> Result<ListAnalysisProvidersResult, ClientError> {
        self.call("admin.analysis.provider.list", &EmptyParams {})
    }

    pub fn analysis_provider_remove(
        &mut self,
        params: &RemoveAnalysisProviderParams,
        idempotency_key: Option<&str>,
    ) -> Result<RemoveAnalysisProviderResult, ClientError> {
        self.call_with_key("admin.analysis.provider.remove", params, idempotency_key)
    }

    pub fn analysis_settings_get(&mut self) -> Result<AnalysisSettings, ClientError> {
        self.call("admin.analysis.settings.get", &EmptyParams {})
    }

    pub fn analysis_settings_set(
        &mut self,
        params: &SetAnalysisSettingsParams,
        idempotency_key: Option<&str>,
    ) -> Result<AnalysisSettings, ClientError> {
        self.call_with_key("admin.analysis.settings.set", params, idempotency_key)
    }

    pub fn analysis_policy_get(
        &mut self,
        params: &GetAnalysisPolicyParams,
    ) -> Result<AnalysisPolicy, ClientError> {
        self.call("admin.analysis.policy.get", params)
    }

    pub fn analysis_policy_list(&mut self) -> Result<AnalysisPolicyListResult, ClientError> {
        self.call("admin.analysis.policy.list", &EmptyParams {})
    }

    pub fn analysis_policy_set(
        &mut self,
        params: &AnalysisPolicy,
        idempotency_key: Option<&str>,
    ) -> Result<AnalysisPolicy, ClientError> {
        self.call_with_key("admin.analysis.policy.set", params, idempotency_key)
    }

    pub fn analysis_batch_preview(
        &mut self,
        params: &AnalysisBatchParams,
    ) -> Result<AnalysisBatchPreviewResult, ClientError> {
        self.call("admin.analysis.batch.preview", params)
    }

    pub fn analysis_batch_submit(
        &mut self,
        params: &AnalysisBatchParams,
        idempotency_key: Option<&str>,
    ) -> Result<AnalysisBatchSubmitResult, ClientError> {
        self.call_with_key("admin.analysis.batch.submit", params, idempotency_key)
    }

    pub fn analysis_batch_preview_by_class(
        &mut self,
        params: &AnalysisBatchByClassParams,
    ) -> Result<AnalysisBatchPreviewResult, ClientError> {
        self.call("admin.analysis.batch.preview", params)
    }

    pub fn analysis_batch_submit_by_class(
        &mut self,
        params: &AnalysisBatchByClassParams,
        idempotency_key: Option<&str>,
    ) -> Result<AnalysisBatchSubmitResult, ClientError> {
        self.call_with_key("admin.analysis.batch.submit", params, idempotency_key)
    }

    pub fn analysis_coverage(
        &mut self,
        params: &AnalysisCoverageParams,
    ) -> Result<AnalysisCoverageResult, ClientError> {
        self.call("analysis.coverage", params)
    }

    pub fn analysis_usage(
        &mut self,
        params: &AnalysisUsageParams,
    ) -> Result<AnalysisUsageResult, ClientError> {
        self.call("admin.analysis.usage", params)
    }

    pub fn analysis_capabilities(
        &mut self,
        params: &AnalysisCapabilitiesParams,
    ) -> Result<AnalysisCapabilitiesResult, ClientError> {
        self.call("admin.analysis.capabilities", params)
    }

    pub fn analysis_switch_preview(
        &mut self,
        params: &AnalysisSwitchParams,
    ) -> Result<AnalysisSwitchPreviewResult, ClientError> {
        self.call("admin.analysis.switch.preview", params)
    }

    pub fn analysis_switch_submit(
        &mut self,
        params: &AnalysisSwitchParams,
        idempotency_key: Option<&str>,
    ) -> Result<AnalysisSwitchSubmitResult, ClientError> {
        self.call_with_key("admin.analysis.switch.submit", params, idempotency_key)
    }

    pub fn analysis_switch_activate(
        &mut self,
        params: &AnalysisSwitchActivateParams,
        idempotency_key: Option<&str>,
    ) -> Result<IndexHeadView, ClientError> {
        self.call_with_key("admin.analysis.switch.activate", params, idempotency_key)
    }

    pub fn analysis_switch_rollback(
        &mut self,
        params: &AnalysisSwitchRollbackParams,
        idempotency_key: Option<&str>,
    ) -> Result<AnalysisSwitchRollbackResult, ClientError> {
        self.call_with_key("admin.analysis.switch.rollback", params, idempotency_key)
    }

    pub fn analysis_index_status(
        &mut self,
        params: &AnalysisIndexStatusParams,
    ) -> Result<AnalysisIndexStatusResult, ClientError> {
        self.call("admin.analysis.index.status", params)
    }

    pub fn analysis_index_compare(
        &mut self,
        params: &AnalysisCompareParams,
    ) -> Result<AnalysisIndexCompareResult, ClientError> {
        self.call("admin.analysis.index.compare", params)
    }

    pub fn admin_field_policy_get(
        &mut self,
        params: &GetFieldPolicyParams,
    ) -> Result<FieldPolicy, ClientError> {
        self.call("admin.field_policy.get", params)
    }

    pub fn admin_field_policy_list(&mut self) -> Result<FieldPolicyListResult, ClientError> {
        self.call("admin.field_policy.list", &EmptyParams {})
    }

    pub fn admin_field_policy_set(
        &mut self,
        params: &FieldPolicySetParams,
        idempotency_key: Option<&str>,
    ) -> Result<FieldPolicy, ClientError> {
        self.call_with_key("admin.field_policy.set", params, idempotency_key)
    }

    pub fn admin_tag_promotion_get(&mut self) -> Result<TagPromotionPolicy, ClientError> {
        self.call("admin.tag_promotion.get", &EmptyParams {})
    }

    pub fn admin_tag_promotion_set(
        &mut self,
        params: &TagPromotionSetParams,
        idempotency_key: Option<&str>,
    ) -> Result<TagPromotionPolicy, ClientError> {
        self.call_with_key("admin.tag_promotion.set", params, idempotency_key)
    }

    pub fn admin_tag_promotion_list(
        &mut self,
        params: &TagPromotionListParams,
    ) -> Result<TagPromotionListResult, ClientError> {
        self.call("admin.tag_promotion.list", params)
    }

    pub fn admin_tag_promotion_revert(
        &mut self,
        params: &TagPromotionRevertParams,
        idempotency_key: Option<&str>,
    ) -> Result<TagPromotionRevertResult, ClientError> {
        self.call_with_key("admin.tag_promotion.revert", params, idempotency_key)
    }

    pub fn admin_controlled_terms_list(
        &mut self,
    ) -> Result<ControlledTermsListResult, ClientError> {
        self.call("admin.controlled_terms.list", &EmptyParams {})
    }

    pub fn admin_controlled_terms_set(
        &mut self,
        params: &ControlledTermSetParams,
        idempotency_key: Option<&str>,
    ) -> Result<ControlledTermSetResult, ClientError> {
        self.call_with_key("admin.controlled_terms.set", params, idempotency_key)
    }

    pub fn admin_audit_read(
        &mut self,
        params: &AuditReadParams,
    ) -> Result<AuditReadResult, ClientError> {
        self.call("admin.audit.read", params)
    }

    pub fn assets_export(
        &mut self,
        params: &ExportParams,
        idempotency_key: Option<&str>,
    ) -> Result<ExportSubmitResult, ClientError> {
        self.call_with_key("assets.export", params, idempotency_key)
    }

    pub fn deliveries_list(
        &mut self,
        params: &DeliveriesListParams,
    ) -> Result<DeliveriesListResult, ClientError> {
        self.call("deliveries.list", params)
    }

    pub fn deliveries_get(
        &mut self,
        params: &DeliveriesGetParams,
    ) -> Result<DeliveryView, ClientError> {
        self.call("deliveries.get", params)
    }

    pub fn assets_save_as(
        &mut self,
        params: &SaveAsParams,
        idempotency_key: Option<&str>,
    ) -> Result<SaveAsSubmitResult, ClientError> {
        self.call_with_key("assets.save_as", params, idempotency_key)
    }

    pub fn approval_request(
        &mut self,
        params: &ApprovalRequestParams,
        idempotency_key: Option<&str>,
    ) -> Result<ApprovalView, ClientError> {
        self.call_with_key("approval.request", params, idempotency_key)
    }

    pub fn admin_approval_policy_get(&mut self) -> Result<ApprovalPolicy, ClientError> {
        self.call("admin.approval.policy.get", &EmptyParams::default())
    }

    pub fn admin_approval_policy_set(
        &mut self,
        params: &ApprovalPolicySetParams,
        idempotency_key: Option<&str>,
    ) -> Result<ApprovalPolicy, ClientError> {
        self.call_with_key("admin.approval.policy.set", params, idempotency_key)
    }

    pub fn admin_approval_list(
        &mut self,
        params: &ApprovalListParams,
    ) -> Result<ApprovalListResult, ClientError> {
        self.call("admin.approval.list", params)
    }

    pub fn admin_approval_get(
        &mut self,
        params: &ApprovalGetParams,
    ) -> Result<ApprovalView, ClientError> {
        self.call("admin.approval.get", params)
    }

    pub fn admin_approval_decide(
        &mut self,
        params: &ApprovalDecideParams,
        idempotency_key: Option<&str>,
    ) -> Result<ApprovalView, ClientError> {
        self.call_with_key("admin.approval.decide", params, idempotency_key)
    }

    pub fn admin_approval_execute(
        &mut self,
        params: &ApprovalExecuteParams,
        idempotency_key: Option<&str>,
    ) -> Result<ApprovalExecuteResult, ClientError> {
        self.call_with_key("admin.approval.execute", params, idempotency_key)
    }

    pub fn admin_approval_revoke(
        &mut self,
        params: &ApprovalRevokeParams,
        idempotency_key: Option<&str>,
    ) -> Result<ApprovalView, ClientError> {
        self.call_with_key("admin.approval.revoke", params, idempotency_key)
    }

    pub fn admin_backup_create(
        &mut self,
        params: &BackupCreateParams,
        idempotency_key: Option<&str>,
    ) -> Result<BackupInfo, ClientError> {
        self.call_with_key("admin.backup.create", params, idempotency_key)
    }

    pub fn admin_backup_verify(
        &mut self,
        params: &BackupVerifyParams,
    ) -> Result<BackupVerifyResult, ClientError> {
        self.call("admin.backup.verify", params)
    }

    pub fn admin_backup_restore(
        &mut self,
        params: &BackupRestoreParams,
        idempotency_key: Option<&str>,
    ) -> Result<RestoreResult, ClientError> {
        self.call_with_key("admin.backup.restore", params, idempotency_key)
    }

    pub fn admin_maintenance_rebuild_index(
        &mut self,
        params: &RebuildIndexParams,
        idempotency_key: Option<&str>,
    ) -> Result<RebuildIndexResult, ClientError> {
        self.call_with_key("admin.maintenance.rebuild_index", params, idempotency_key)
    }

    pub fn admin_jobs_diagnose(
        &mut self,
        params: &DiagnoseJobsParams,
    ) -> Result<JobDiagnoseResult, ClientError> {
        self.call("admin.jobs.diagnose", params)
    }

    pub fn admin_media_index_submit(
        &mut self,
        params: &MediaIndexSubmitParams,
        idempotency_key: Option<&str>,
    ) -> Result<MediaIndexSubmitResult, ClientError> {
        self.call_with_key("admin.media_index.submit", params, idempotency_key)
    }

    pub fn assets_rights_get(
        &mut self,
        params: &RightsGetParams,
    ) -> Result<RightsView, ClientError> {
        self.call("assets.rights.get", params)
    }

    pub fn admin_rights_get(
        &mut self,
        params: &AdminRightsGetParams,
    ) -> Result<RightsView, ClientError> {
        self.call("admin.rights.get", params)
    }

    pub fn admin_rights_revise(
        &mut self,
        params: &AdminRightsReviseParams,
        idempotency_key: Option<&str>,
    ) -> Result<RightsView, ClientError> {
        self.call_with_key("admin.rights.revise", params, idempotency_key)
    }

    pub fn admin_rights_backfill(
        &mut self,
        params: &AdminRightsBackfillParams,
        idempotency_key: Option<&str>,
    ) -> Result<AdminRightsBackfillResult, ClientError> {
        self.call_with_key("admin.rights.backfill", params, idempotency_key)
    }

    pub fn admin_rights_revert(
        &mut self,
        params: &AdminRightsRevertParams,
        idempotency_key: Option<&str>,
    ) -> Result<RightsView, ClientError> {
        self.call_with_key("admin.rights.revert", params, idempotency_key)
    }

    pub fn admin_access_rule_get(
        &mut self,
        params: &AccessRuleGetParams,
    ) -> Result<AccessRuleView, ClientError> {
        self.call("admin.access.rule.get", params)
    }

    pub fn admin_access_rule_list(
        &mut self,
        params: &AccessRuleListParams,
    ) -> Result<AccessRuleListResult, ClientError> {
        self.call("admin.access.rule.list", params)
    }

    pub fn admin_access_rule_set(
        &mut self,
        params: &AccessRuleSetParams,
        idempotency_key: Option<&str>,
    ) -> Result<AccessRuleSetResult, ClientError> {
        self.call_with_key("admin.access.rule.set", params, idempotency_key)
    }

    pub fn admin_access_rule_delete(
        &mut self,
        params: &AccessRuleDeleteParams,
        idempotency_key: Option<&str>,
    ) -> Result<AccessRuleDeleteResult, ClientError> {
        self.call_with_key("admin.access.rule.delete", params, idempotency_key)
    }

    pub fn admin_transfer_preflight(
        &mut self,
        params: &TransferPreflightParams,
    ) -> Result<TransferPreflightResult, ClientError> {
        self.call("admin.transfer.preflight", params)
    }

    pub fn admin_transfer_export(
        &mut self,
        params: &TransferExportParams,
        idempotency_key: Option<&str>,
    ) -> Result<TransferExportResult, ClientError> {
        self.call_with_key("admin.transfer.export", params, idempotency_key)
    }

    pub fn admin_transfer_import(
        &mut self,
        params: &TransferImportParams,
        idempotency_key: Option<&str>,
    ) -> Result<TransferImportResult, ClientError> {
        self.call_with_key("admin.transfer.import", params, idempotency_key)
    }

    pub fn admin_transfer_finalize(
        &mut self,
        params: &TransferFinalizeParams,
        idempotency_key: Option<&str>,
    ) -> Result<TransferFinalizeResult, ClientError> {
        self.call_with_key("admin.transfer.finalize", params, idempotency_key)
    }

    pub fn admin_transfer_status(
        &mut self,
        params: &TransferStatusParams,
    ) -> Result<TransferStatusResult, ClientError> {
        self.call("admin.transfer.status", params)
    }

    pub fn admin_tenant_get(&mut self) -> Result<TenantGetResult, ClientError> {
        self.call("admin.tenant.get", &EmptyParams {})
    }

    pub fn admin_tenant_set(
        &mut self,
        params: &TenantSetParams,
        idempotency_key: Option<&str>,
    ) -> Result<TenantSetResult, ClientError> {
        self.call_with_key("admin.tenant.set", params, idempotency_key)
    }

    pub fn admin_tenant_ensure(
        &mut self,
        params: &TenantEnsureParams,
        idempotency_key: Option<&str>,
    ) -> Result<TenantEnsureResult, ClientError> {
        self.call_with_key("admin.tenant.ensure", params, idempotency_key)
    }

    pub fn admin_tenant_stats(&mut self) -> Result<TenantStatsResult, ClientError> {
        self.call("admin.tenant.stats", &EmptyParams {})
    }

    pub fn admin_search_service_get(&mut self) -> Result<SearchServiceStatus, ClientError> {
        self.call("admin.search_service.get", &EmptyParams {})
    }

    pub fn admin_search_service_set(
        &mut self,
        params: &SearchServiceSetParams,
        idempotency_key: Option<&str>,
    ) -> Result<SearchServiceSetResult, ClientError> {
        self.call_with_key("admin.search_service.set", params, idempotency_key)
    }

    pub fn admin_search_service_sync(
        &mut self,
        idempotency_key: Option<&str>,
    ) -> Result<SearchServiceSyncResult, ClientError> {
        self.call_with_key(
            "admin.search_service.sync",
            &EmptyParams {},
            idempotency_key,
        )
    }
}

/// Reads and trims an admin token from an explicit file path.
pub fn read_admin_token_file(path: &Path) -> Result<String, ClientError> {
    let token = std::fs::read_to_string(path)?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err(ClientError::Protocol(format!(
            "admin token file {} is empty",
            path.display()
        )));
    }
    Ok(token)
}

fn read_admin_token(runtime_dir: &Path) -> Result<String, ClientError> {
    read_admin_token_file(&runtime_dir.join("admin.token"))
}

/// Path of the single-line TCP descriptor written by Core when a TCP listener
/// is enabled for the channel.
pub fn tcp_descriptor_path(runtime_dir: &Path, channel: Channel) -> std::path::PathBuf {
    runtime_dir.join(match channel {
        Channel::Data => "data.tcp",
        Channel::Admin => "admin.tcp",
    })
}

/// Reads the actual `ip:port` from a runtime TCP descriptor, or `None` when
/// the descriptor does not exist.
pub fn read_tcp_descriptor(
    runtime_dir: &Path,
    channel: Channel,
) -> Result<Option<String>, ClientError> {
    let path = tcp_descriptor_path(runtime_dir, channel);
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ClientError::Io(error)),
    };
    let trimmed = contents.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) || trimmed.contains('\n') {
        return Err(ClientError::Protocol(format!(
            "TCP descriptor {} is malformed",
            path.display()
        )));
    }
    Ok(Some(trimmed.to_string()))
}

fn connect_tcp(addr: &str) -> Result<std::net::TcpStream, ClientError> {
    use std::net::ToSocketAddrs;
    if addr.trim().is_empty() || addr.trim() != addr {
        return Err(ClientError::Protocol(
            "TCP address must not be empty or padded with whitespace".to_string(),
        ));
    }
    let addresses = addr.to_socket_addrs().map_err(ClientError::Io)?;
    let mut last_error: Option<io::Error> = None;
    let mut any = false;
    for socket_addr in addresses {
        any = true;
        match std::net::TcpStream::connect_timeout(&socket_addr, TCP_CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(ClientError::Io(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            if any {
                "failed to connect to TCP address".to_string()
            } else {
                format!("TCP address `{addr}` resolved to no socket addresses")
            },
        )
    })))
}

#[cfg(unix)]
fn connect_transport(runtime_dir: &Path, channel: Channel) -> Result<LocalTransport, ClientError> {
    let endpoint = match channel {
        Channel::Data => runtime_dir.join("data.sock"),
        Channel::Admin => runtime_dir.join("admin.sock"),
    };
    Ok(std::os::unix::net::UnixStream::connect(endpoint)?)
}

#[cfg(windows)]
fn connect_transport(runtime_dir: &Path, channel: Channel) -> Result<LocalTransport, ClientError> {
    let descriptor = match channel {
        Channel::Data => runtime_dir.join("data.pipe"),
        Channel::Admin => runtime_dir.join("admin.pipe"),
    };
    let pipe_name = std::fs::read_to_string(&descriptor)?.trim().to_string();
    if pipe_name.is_empty() {
        return Err(ClientError::Protocol(format!(
            "pipe descriptor {} is empty",
            descriptor.display()
        )));
    }
    Ok(win::connect(&pipe_name)?)
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::io::{self, Read, Write};
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

    pub struct PipeStream {
        handle: HANDLE,
    }

    // Named pipe handles are owned exclusively by this stream; reading and
    // writing happen on one thread at a time like UnixStream.
    unsafe impl Send for PipeStream {}

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn connect(pipe_name: &str) -> io::Result<PipeStream> {
        use std::time::{Duration, Instant};

        let name = wide(pipe_name);
        let open = || unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut busy_observed = false;
        loop {
            let handle = open();
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                return Ok(PipeStream { handle });
            }
            let error = io::Error::last_os_error();
            let code = error.raw_os_error();
            // The server creates the next listening instance only after
            // accepting a connection, so concurrent clients see
            // ERROR_PIPE_BUSY and must wait for a new instance instead of
            // giving up after one retry.
            let retryable = code == Some(ERROR_PIPE_BUSY as i32)
                || (busy_observed && code == Some(ERROR_FILE_NOT_FOUND as i32));
            if !retryable {
                return Err(error);
            }
            if code == Some(ERROR_PIPE_BUSY as i32) {
                busy_observed = true;
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(error);
            }
            let remaining_ms = (deadline - now).as_millis().clamp(1, u32::MAX as u128) as u32;
            let waited = unsafe { WaitNamedPipeW(name.as_ptr(), remaining_ms) };
            if waited != 0 {
                continue;
            }
            let wait_error = io::Error::last_os_error();
            let wait_code = wait_error.raw_os_error();
            if matches!(
                wait_code,
                Some(code)
                    if code == ERROR_FILE_NOT_FOUND as i32
                        || code == ERROR_PIPE_BUSY as i32
            ) && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            return Err(error);
        }
    }

    impl Read for PipeStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut read: u32 = 0;
            let len = buf.len().min(u32::MAX as usize) as u32;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    buf.as_mut_ptr(),
                    len,
                    &mut read,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(read as usize)
        }
    }

    impl Write for PipeStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut written: u32 = 0;
            let len = buf.len().min(u32::MAX as usize) as u32;
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    buf.as_ptr(),
                    len,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for PipeStream {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}
