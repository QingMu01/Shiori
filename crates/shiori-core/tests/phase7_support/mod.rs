//! Shared helpers for phase 7 historical-upgrade and joint acceptance tests.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_core::test_support::{
    HISTORICAL_V1_SCHEMA_VERSION, HistoricalLibrary, HistoricalSeedAsset,
};
use shiori_hub::{
    Hub, HubSearchParams, LibraryFailoverParams, TransferCommitParams, TransferPlanParams,
};
use tempfile::TempDir;

pub(crate) const TEST_CLOCK: &str = "2026-12-24T12:00:00Z";
pub(crate) const SERIES: &str = "series-r7";
pub(crate) const AI_PRINCIPAL: &str = "ai-scout";
pub(crate) const TENANT_A: &str = "tenant-a";
pub(crate) const TENANT_B: &str = "tenant-b";

#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;
pub(crate) use shiori_testkit::tools::require_ffmpeg_or_skip;
pub(crate) use shiori_testkit::wait::wait_until;

mod api;
mod fixtures;
mod helpers;
mod process;
mod provider;
mod upgrade;
mod workflow;

pub(crate) use api::*;
pub(crate) use fixtures::*;
pub(crate) use helpers::*;
pub(crate) use process::*;
pub(crate) use provider::*;
#[allow(unused_imports)]
pub(crate) use upgrade::*;
#[allow(unused_imports)]
pub(crate) use workflow::*;
