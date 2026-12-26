use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier,
    ContentReadParams, ErrorCode, FrameStructureMode, FrameStructureSpec, GetJobParams,
    ImportCommitParams, ImportManifest, ImportPlanParams, ImportPreviewOptions, IssueSessionParams,
    IssueSessionResult, JobResult, JobStatus, PreviewBackground, PreviewKind, PreviewReadParams,
    PreviewsGetParams, PrincipalKind, PrincipalRef, SequenceSpec,
};
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

use shiori_testkit::process::CoreServer;

mod commit_changes;
mod draft_preview_options;
mod fault_recovery;
mod legacy_manifests;
mod named_sequences;
mod outbox_poison;
mod permissions;
mod plan_previews;
mod plan_validation;
mod preview_lifecycle;
mod preview_replay;
mod processor_switch;
mod support;
