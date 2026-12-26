use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::json;
use shiori_api::{
    AddImportRootParams, ApiClient, AssetGetRequest, AssetsGetParams, ContentReadParams, ErrorCode,
    FileRole, FileSpec, FrameSpec, FrameStructureMode, FrameStructureSpec, ImportCommitParams,
    ImportManifest, ImportManifestItem, ImportPlanParams, JobResult, JobStatus, MetadataFields,
    Point, PreviewBackground, PreviewKind, PreviewReadParams, PreviewsGetParams, Rect,
    ReplaceContentParams, SearchFilters, SearchParams, SequenceSpec, Size,
};
use shiori_core::samples;
use shiori_testkit::assert::expect_api_error;
use shiori_testkit::process::CoreServer;
use shiori_testkit::wait::wait_job_terminal as wait_job;
use tempfile::TempDir;

mod explicit_atlas;
mod files_and_multifile;
mod sequences;
mod support;
mod validation;
