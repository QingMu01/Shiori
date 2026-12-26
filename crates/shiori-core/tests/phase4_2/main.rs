use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::SampleCode;

mod compare;
mod locality;
mod migration;
mod queued;
mod recovery;
mod support;
mod switch;
