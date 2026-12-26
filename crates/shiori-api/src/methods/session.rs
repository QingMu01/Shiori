//! `session.info` and `session.capabilities` (design §8.4, contract §8.46).

use serde::{Deserialize, Serialize};

use crate::model::{AssetClass, CapabilityTier, PreviewKind, PrincipalRef, SessionInfo};

// ---------------------------------------------------------------------------
// session.info (used by adapters to learn the effective principal/tier)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWhoAmIResult {
    pub is_admin: bool,
    pub principal: PrincipalRef,
    // The contract returns explicit `null` for admin sessions.
    #[serde(default)]
    pub effective_tier: Option<CapabilityTier>,
    #[serde(default)]
    pub session: Option<SessionInfo>,
}

// ---------------------------------------------------------------------------
// session.capabilities (design §8.4, contract §8.46)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobViewScope {
    OwnOrLibraryVisible,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCancelScope {
    Own,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobScopeInfo {
    pub view: JobViewScope,
    pub cancel: JobCancelScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateSetLimits {
    pub max_sets: u32,
    pub min_capacity: u32,
    pub max_capacity: u32,
    pub default_capacity: u32,
    pub min_ttl_seconds: u64,
    pub max_ttl_seconds: u64,
    pub default_ttl_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCapabilities {
    pub is_admin: bool,
    pub principal: PrincipalRef,
    pub effective_tier: Option<CapabilityTier>,
    pub session: Option<SessionInfo>,
    pub library_id: String,
    pub allowed_methods: Vec<String>,
    pub job_scope: JobScopeInfo,
    pub candidate_sets: CandidateSetLimits,
    pub supported_asset_classes: Vec<AssetClass>,
    pub supported_preview_kinds: Vec<PreviewKind>,
    pub max_request_bytes: u64,
    pub max_response_bytes: u64,
    pub max_content_read_bytes: u64,
}
