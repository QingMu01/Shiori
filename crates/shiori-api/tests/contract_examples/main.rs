#![recursion_limit = "512"]

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use shiori_api::*;

mod admin_and_import;
mod advanced_contracts;
mod analysis;
mod assets;
mod envelope;
mod metadata_contracts;
mod search_and_frames;
mod support;
