#[path = "../common/mod.rs"]
mod common;
use std::fs;

use base64::Engine as _;
use common::{
    Fixture, McpClient, grid_frame_structure, issue_session, wait_index_ready, wait_mcp_job,
};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier, CreateUploadSessionParams,
    ErrorCode, ListUploadSessionsParams, Placement, PurgeRetentionItem, PurgeRetentionParams,
    RevokeSessionParams, UploadPutParams, UploadSealParams, UploadSessionStatus,
};

mod import_assets;
mod move_and_lifecycle;
mod replace_and_frame;
mod support;
mod validation;
