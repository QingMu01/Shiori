//! Save selected content as a new asset (`assets.save_as`, contract §8.40).
//!
//! A save-as job reuses the source blobs, records its provenance
//! (`derived_from`) and runs asynchronously like export. Sibling files follow
//! that flow: `params` and `selection` (request side), `submit`, then
//! `job_payload`, `files` and `job` (execution side). This file re-exports the
//! entry points other modules call (`crate::save_as::X`).

mod files;
mod job;
mod job_payload;
mod params;
mod selection;
mod submit;

use serde_json::Value;
use shiori_api::ApiError;

use self::job::run_save_as_job;
use crate::jobs::{ClaimedJob, JobRunner};
use crate::process::state::CoreState;

pub(crate) use self::job::finalize_cancelled_save_as_job_tx;
pub use self::job::{SaveAsRunner, register_default_runner};
pub(crate) use self::submit::submit;

impl JobRunner for SaveAsRunner {
    fn kind(&self) -> &'static str {
        "save_as"
    }

    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
        run_save_as_job(state, job)
    }
}
