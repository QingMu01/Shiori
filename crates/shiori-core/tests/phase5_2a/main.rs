//! Phase 5.2A integration tests: timed media engine, shared sampling plans,
//! timed preview/export/save-as, schema v19 migration/backup and tool
//! degradation.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::timed::{
    StoredMediaFrame, compute_timed_targets, logical_display_dimensions, map_targets_to_frames,
    output_canvas_size, rotate_rgba,
};
use shiori_testkit::tools::require_ffmpeg_or_skip;
use tempfile::TempDir;

mod lifecycle;
mod media_errors;
mod sampling;
mod save_as;
mod schema;
mod support;
mod tool_degradation;
mod video_import;
