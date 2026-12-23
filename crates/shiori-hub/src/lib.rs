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
pub mod transfer;

use std::path::PathBuf;

pub use error::HubError;
pub use search::{
    HubAssetGetResult, HubContentInspectResult, HubContentReadResult, HubCoverage,
    HubDuplicateSource, HubIndexGeneration, HubLibraryCoverage, HubPreviewGetResult,
    HubPreviewReadResult, HubSearchCard, HubSearchParams, HubSearchResult,
};
pub use state::{
    HubState, LibraryRecord, LibraryRef, StateAuditEntry, TransferRecord, TransferStep,
};
pub use transfer::{
    TransferCommitParams, TransferCommitResult, TransferListResult, TransferPlanParams,
    TransferPlanResult, TransferResumeItem, TransferResumeResult, TransferStatusView,
};

use state::{HubState as HubStateType, load_state, save_state};

#[derive(Debug, Clone)]
pub struct Hub {
    pub hub_dir: PathBuf,
}

impl Hub {
    pub fn new(hub_dir: impl Into<PathBuf>) -> Self {
        let hub_dir = hub_dir.into();
        let hub_dir = std::path::absolute(&hub_dir).unwrap_or(hub_dir);
        Self { hub_dir }
    }

    pub fn default_hub() -> Self {
        Self::new(state::default_hub_dir())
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
        self.update_state(|state| {
            state::push_audit(state, op, detail);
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
