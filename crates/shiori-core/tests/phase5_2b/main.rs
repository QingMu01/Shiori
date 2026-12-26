//! Phase 5.2B integration tests: schema v20, media index checkpoints,
//! subtitles/transcription/OCR units, timed search/find_similar, audition,
//! transcription locality/coverage/failures and version isolation.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::*;
use shiori_testkit::tools::require_ffmpeg_or_skip;
use tempfile::TempDir;

mod media_flow;
mod media_index_control;
mod multi_track;
mod rebuild;
mod schema;
mod stub;
mod support;
mod timed_helpers;
mod transcription;
