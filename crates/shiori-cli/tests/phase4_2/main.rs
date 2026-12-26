use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_testkit::assert::parse_json_output as parse_json;
use shiori_testkit::cli::{CliRunner, for_shiori_bin};

mod index_compare;
mod provider;
mod support;
mod switch;
