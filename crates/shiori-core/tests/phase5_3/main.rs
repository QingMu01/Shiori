//! Phase 5.3 integration tests: 3D, Spine and Live2D model packages,
//! deterministic previews, model search facets, schema v21 and backups.

#[allow(dead_code)]
#[path = "../phase5_3_support/mod.rs"]
mod phase5_3_support;

use std::fs;
use std::path::Path;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;

mod export;
mod gltf;
mod render;
mod schema;
mod search;
mod spine_live2d;
mod support;
mod validation;
