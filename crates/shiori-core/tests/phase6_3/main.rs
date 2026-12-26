//! Phase 6.3 integration tests: schema v23 conflict decisions, events.watch
//! long polling with actor/diff visibility, metadata and playback-semantics
//! merges, and cross-client reconnection.

#[allow(dead_code)]
#[path = "../phase5_3_support/mod.rs"]
mod phase5_3_support;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_testkit::assert::expect_api_error;

use phase5_3_support::*;

mod collaboration;
mod events_watch;
mod frame_structure_merge;
mod metadata_merge;
mod metadata_merge_policy;
mod schema_migration;
mod support;
