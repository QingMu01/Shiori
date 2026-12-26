//! Phase 6.1 integration tests: schema v22 transfer receipts, cross-library
//! package export/import/finalize/status and backup preservation.

#[allow(dead_code)]
#[path = "../phase5_3_support/mod.rs"]
mod phase5_3_support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;

mod conflicts;
mod export_reuse;
mod package_reuse;
mod schema;
mod support;
mod transfer_flow;
