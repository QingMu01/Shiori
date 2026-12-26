#[path = "../common/mod.rs"]
mod common;
use std::fs;

use common::{
    Fixture, McpClient, add_root, commit_manifest, issue_session, large_noise_png, start_core,
    target_search_args, wait_job,
};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, CapabilityTier, ErrorCode, FacetsListParams, FileRole, FileSpec, FrameSpec,
    FrameStructureMode, FrameStructureSpec, ImportManifest, ImportManifestItem, MetadataFields,
    PreviewReadParams, PreviewReadResult, RevokeSessionParams, SequenceSpec,
};

mod assets_and_content;
mod facets_and_jobs;
mod resource_limits;
mod search_assets;
mod support;
mod tool_surface;
