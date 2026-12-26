use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

use shiori_testkit::assert::expect_api_error;
use shiori_testkit::process::CoreServer;

mod batch_recovery;
mod batches;
mod ocr;
mod policy_scheduling;
mod provider_runtime;
mod provider_stub;
mod provider_validation;
mod support;
