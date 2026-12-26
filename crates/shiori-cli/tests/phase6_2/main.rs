//! Phase 6.2A/B CLI + hub end-to-end tests: tenant ownership, tenant-scoped
//! search/routing/transfers, quotas, remote TCP transport, host failover and
//! the independent read-only search service.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;

use shiori_testkit::assert::parse_json_output as parse_json;
use shiori_testkit::cli::{CliRunner, for_shiori_bin};

mod cli_contract;
mod failover_restore;
mod membership;
mod runtime_binding;
mod search_service;
mod support;
mod tenant_isolation;
