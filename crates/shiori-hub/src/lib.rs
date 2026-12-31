//! Shiori multi-library coordinator.
//!
//! Each library keeps its own authoritative Core. The hub only stores local
//! coordination state (registered runtime/library directories, transfer
//! progress and audit) and talks to every Core through `shiori-api`; it never
//! opens a library database or Blob store directly.

pub mod error;
pub mod library;
pub mod search;
pub mod session;
pub mod state;
pub mod tenant;
pub mod transfer;
pub mod workspace;

use std::path::PathBuf;

pub use error::HubError;
pub use library::{
    LibraryAddResult, LibraryFailoverParams, LibraryFailoverResult, LibraryListResult,
    LibraryProbeListResult, LibraryProbeResult, LibraryRemoveResult, LibraryTransportOptions,
};
pub use search::{
    HubAssetGetResult, HubContentInspectResult, HubContentReadResult, HubCoverage,
    HubDuplicateSource, HubIndexGeneration, HubLibraryCoverage, HubPreviewGetResult,
    HubPreviewReadResult, HubSearchCard, HubSearchParams, HubSearchResult, SearchCursor,
    WorkspaceSearchScope, decode_search_cursor, encode_search_cursor, search_libraries,
};
pub use state::{
    HubState, LibraryRecord, LibraryRef, StateAuditEntry, TenantQuota, TransferRecord,
    TransferStep, WorkspaceLibrary, WorkspaceRecord,
};
pub use tenant::{TenantGetResult, TenantListResult, TenantSetQuotaResult, TenantSummary};
pub use transfer::{
    TransferCommitParams, TransferCommitResult, TransferListResult, TransferPlanParams,
    TransferPlanResult, TransferResumeItem, TransferResumeResult, TransferStatusView,
};
pub use workspace::{
    WorkspaceCreateParams, WorkspaceCreateResult, WorkspaceDeleteResult, WorkspaceGetResult,
    WorkspaceLibraryStatus, WorkspaceListResult, WorkspaceStatusResult, WorkspaceUpdateParams,
    WorkspaceUpdateResult,
};

use state::{HubState as HubStateType, load_state, save_state};

#[derive(Debug, Clone)]
pub struct Hub {
    pub hub_dir: PathBuf,
    pub tenant_id: String,
}

impl Hub {
    pub fn new(hub_dir: impl Into<PathBuf>) -> Self {
        let hub_dir = hub_dir.into();
        let hub_dir = std::path::absolute(&hub_dir).unwrap_or(hub_dir);
        Self {
            hub_dir,
            tenant_id: state::default_tenant_id(),
        }
    }

    /// Hub handle scoped to an explicit tenant id.
    pub fn with_tenant(hub_dir: impl Into<PathBuf>, tenant_id: impl Into<String>) -> Self {
        let mut hub = Self::new(hub_dir);
        let tenant_id = tenant_id.into();
        if !tenant_id.is_empty() {
            hub.tenant_id = tenant_id;
        }
        hub
    }

    pub fn default_hub() -> Self {
        Self::new(state::default_hub_dir())
    }

    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }

    fn state_error(&self, message: String) -> HubError {
        HubError::new("state_error", message)
            .with_detail("hub_dir", self.hub_dir.to_string_lossy().into_owned())
    }

    pub fn load_state(&self) -> Result<HubStateType, HubError> {
        load_state(&self.hub_dir).map_err(|message| self.state_error(message))
    }

    pub fn save_state(&self, state: &mut HubStateType) -> Result<(), HubError> {
        save_state(&self.hub_dir, state).map_err(|message| self.state_error(message))
    }

    pub fn append_audit(&self, op: &str, detail: serde_json::Value) -> Result<(), HubError> {
        let tenant = self.tenant_id.clone();
        self.update_state(|state| {
            state::push_audit_for_tenant(state, &tenant, op, detail);
            Ok(())
        })
    }

    /// Locked read-modify-write of hub.json. The lock is held only while
    /// reading and atomically replacing the local state file.
    pub fn update_state<T>(
        &self,
        update: impl FnOnce(&mut HubStateType) -> Result<T, HubError>,
    ) -> Result<T, HubError> {
        let _lock = state::lock_state(&self.hub_dir).map_err(|error| self.state_error(error))?;
        let mut state =
            state::load_state_unlocked(&self.hub_dir).map_err(|error| self.state_error(error))?;
        let value = update(&mut state)?;
        state::save_state_unlocked(&self.hub_dir, &mut state)
            .map_err(|error| self.state_error(error))?;
        Ok(value)
    }
}
