use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, AssetClass, AssetGetRequest, AssetsGetParams, CapabilityTier,
    ClientError, ErrorCode, FacetsListParams, FileRole, FrameOrder, FrameSpec, FrameStructureMode,
    FrameStructureSpec, GridSpec, ImportCommitParams, ImportManifest, ImportManifestItem,
    ImportPlanParams, IssueSessionParams, IssueSessionResult, JobResult, JobStatus, MetadataFields,
    MetadataPatch, PreviewBackground, PreviewKind, PrincipalKind, PrincipalRef, Rect,
    ReplaceContentParams, SearchFilters, SearchParams, SearchPreviewRequest, SequenceSpec, Size,
    TrashParams, UpdateMetadataItem, UpdateMetadataParams,
};
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

use shiori_testkit::process::CoreServer;

mod dimensions;
mod facets;
mod frame_modes;
mod hard_filters;
mod lexical;
mod lifecycle;
mod permissions;
mod previews;
mod support;
mod target_search;
