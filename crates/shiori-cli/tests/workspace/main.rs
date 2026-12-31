//! Workspace control CLI + hub data-only search tests against real Core
//! processes.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};
use shiori_api::*;
use shiori_hub::{Hub, HubSearchParams};
use shiori_testkit::assert::parse_json_output as parse_json;
use shiori_testkit::cli::{CliRunner, for_shiori_bin};
use shiori_testkit::wait::{job_timeout, wait_job_terminal, wait_until};

mod cli_contract;
mod crud;
mod data_only_search;
mod support;
mod tenant_isolation;
