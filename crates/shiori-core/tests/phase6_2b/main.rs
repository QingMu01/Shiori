//! Phase 6.2B integration tests: independent read-only search service.
//!
//! Covers admin configuration/sync, real `shiori-search` subprocesses, parity
//! with the in-process lexical path, scope/version invalidation, security
//! review against a hostile service stub, fallback, snapshot rebuild and
//! standalone service protocol/limits.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_core::search::search_service::{
    MAX_SERVICE_RESPONSE_BYTES, SNAPSHOT_SCHEMA_VERSION, SnapshotDocument, SnapshotFile,
    load_snapshot_file,
};
use shiori_testkit::assert::expect_api_error;
use shiori_testkit::process::CoreServer;
use tempfile::TempDir;

mod binary;
mod config;
mod fallback;
mod parity;
mod restore;
mod review;
mod scope;
mod support;
