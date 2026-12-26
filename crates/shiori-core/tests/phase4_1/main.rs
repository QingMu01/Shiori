use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_testkit::process::CoreServer;
use tempfile::TempDir;

#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;

mod candidate_management;
mod candidate_writeback;
mod find_similar;
mod jobs;
mod schema_and_capabilities;
mod support;
