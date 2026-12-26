//! Controlled upload sessions (`admin.upload_session.*`, contract §8.36+).

use serde::{Deserialize, Serialize};

use crate::model::Placement;

// ---------------------------------------------------------------------------
// admin.upload_session.*
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadSessionStatus {
    Open,
    Sealed,
    Consumed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadFileInfo {
    pub path: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSessionInfo {
    pub upload_id: String,
    /// Data session binding; omitted for admin-owned upload sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub target_placement: Placement,
    pub status: UploadSessionStatus,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<String>,
    #[serde(default)]
    pub files: Vec<UploadFileInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUploadSessionParams {
    /// Omitted or null creates an admin-owned upload session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
}

pub type CreateUploadSessionResult = UploadSessionInfo;

pub type UploadSessionCreateParams = CreateUploadSessionParams;

pub type UploadSessionCreateResult = CreateUploadSessionResult;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListUploadSessionsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<UploadSessionStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListUploadSessionsResult {
    pub sessions: Vec<UploadSessionInfo>,
}

pub type UploadSessionListParams = ListUploadSessionsParams;

pub type UploadSessionListResult = ListUploadSessionsResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadPutParams {
    pub upload_id: String,
    pub path: String,
    pub offset: u64,
    pub data_base64: String,
}

pub type PutUploadFileParams = UploadPutParams;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadPutResult {
    pub upload_id: String,
    pub path: String,
    pub size_bytes: u64,
    pub received_offset: u64,
}

pub type UploadSessionPutParams = UploadPutParams;

pub type UploadSessionPutResult = UploadPutResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadSealParams {
    pub upload_id: String,
}

pub type SealUploadSessionParams = UploadSealParams;

pub type UploadSessionSealParams = UploadSealParams;

pub type UploadSealResult = UploadSessionInfo;

pub type UploadSessionSealResult = UploadSessionInfo;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadCancelParams {
    pub upload_id: String,
}

pub type CancelUploadSessionParams = UploadCancelParams;

pub type UploadSessionCancelParams = UploadCancelParams;

pub type UploadCancelResult = UploadSessionInfo;

pub type UploadSessionCancelResult = UploadSessionInfo;
