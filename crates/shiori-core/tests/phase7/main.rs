//! Phase 7 joint acceptance tests: historical library upgrades and the full
//! edition workflow across two libraries, tenants, model switches, restarts
//! and backup restore.

#[path = "../phase7_support/mod.rs"]
mod phase7_support;

use std::fs;
use std::process::Command;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::test_support::{
    HISTORICAL_MVP_SCHEMA_VERSION, HISTORICAL_V1_SCHEMA_VERSION, create_historical_library,
};

use phase7_support::*;

mod historical;
mod workflow;
