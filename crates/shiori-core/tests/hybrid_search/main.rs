use std::collections::HashMap;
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
use sha2::{Digest, Sha256};
use shiori_api::*;
use tempfile::TempDir;

use shiori_testkit::assert::expect_api_error;
use shiori_testkit::process::CoreServer;

mod corpus;
mod eval_fixtures;
mod eval_freshness;
mod eval_support;
mod evaluation;
mod hybrid_ranking;
mod hybrid_vectors;
mod provider_stub;
mod query_routes;
mod support;
