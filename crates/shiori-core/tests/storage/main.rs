use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier, ClientError,
    ContentReadParams, ErrorCode, EventsReadParams, FrameStructureMode, FrameStructureSpec,
    GcParams, GetJobParams, ImportManifest, ImportPlanParams, ImportWarning, IssueSessionParams,
    IssueSessionResult, MetadataPatch, PreviewKind, PreviewReadParams, PreviewsGetParams,
    PrincipalKind, PrincipalRef, SessionQuota, UpdateMetadataParams,
};
use shiori_core::assets::frames;
use shiori_core::samples::{self, SampleCode};
use shiori_core::test_support::{self, SeedAssetSpec};
use tempfile::TempDir;

use shiori_testkit::assert::expect_api_error;
use shiori_testkit::process::CoreServer;

mod content_mutation;
mod faults;
mod frame_and_content;
mod jobs_workers;
mod legacy_schema;
mod metadata_lifecycle;
mod migrations;
mod retention_quota;
mod runtime_validation;
mod support;
