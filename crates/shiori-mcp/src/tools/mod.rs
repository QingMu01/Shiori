//! `tools/call` execution: the dispatcher, the shared output envelope and
//! the content-block builders (docs/contracts/mcp.md §3).
//!
//! One file per tool family; `text` holds the formatting helpers that several
//! families share. Every tool returns a `ToolOutput`; errors are turned into
//! MCP error results by the server.

mod assets;
mod candidates;
mod content;
mod import;
mod inspect;
mod jobs;
mod lifecycle;
mod previews;
mod rights;
mod search;
mod text;
mod versions;

use serde_json::{Value, json};
use shiori_api::{ApiError, ErrorCode};

use self::assets::{get_assets, update_collections, update_metadata};
use self::candidates::manage_candidates;
use self::content::{export_assets, read_content};
use self::import::import_assets;
use self::inspect::inspect_content;
use self::jobs::{cancel_job, get_capabilities, get_job};
use self::lifecycle::{delete_assets, move_assets, restore_assets};
use self::previews::get_previews;
use self::rights::get_rights;
pub(crate) use self::search::execute_workspace_multi_search;
use self::search::{find_similar, list_facets, search_assets};
use self::versions::{replace_asset_content, set_frame_structure};
use crate::context::CallContext;
use crate::core_client::CoreError;

pub struct ToolOutput {
    pub content: Vec<Value>,
    pub structured: Value,
}

impl ToolOutput {
    pub fn into_result(self) -> Value {
        json!({
            "isError": false,
            "content": self.content,
            "structuredContent": self.structured,
        })
    }
}

pub fn unknown_tool_error(name: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, format!("unknown tool `{name}`"))
        .with_detail("reason", "unknown_tool")
        .with_detail("tool", name)
}

pub fn tool_error(error: &ApiError) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": format!("{}: {}", error.code, error.message) }],
        "structuredContent": { "error": error },
    })
}

pub(crate) fn text_block(text: impl Into<String>) -> Value {
    json!({ "type": "text", "text": text.into() })
}

pub(crate) fn image_block(data: impl Into<String>, mime: impl Into<String>) -> Value {
    json!({ "type": "image", "data": data.into(), "mimeType": mime.into() })
}

pub(crate) fn resource_link(uri: String, name: String, mime: String) -> Value {
    json!({ "type": "resource_link", "uri": uri, "name": name, "mimeType": mime })
}

pub fn execute_tool(
    ctx: &CallContext,
    name: &str,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    // Library selectors are adapter-level routing fields; Core DTOs reject
    // unknown fields, so strip them before every mapped call.
    let mut cleaned = arguments.clone();
    if let Some(object) = cleaned.as_object_mut() {
        object.remove("library");
        object.remove("libraries");
    }
    let arguments = &cleaned;
    match name {
        "search_assets" => search_assets(ctx, arguments),
        "get_assets" => get_assets(ctx, arguments),
        "get_previews" => get_previews(ctx, arguments),
        "read_content" => read_content(ctx, arguments),
        "list_facets" => list_facets(ctx, arguments),
        "get_job" => get_job(ctx, arguments),
        "update_metadata" => update_metadata(ctx, arguments),
        "update_collections" => update_collections(ctx, arguments),
        "import_assets" => import_assets(ctx, arguments),
        "replace_asset_content" => replace_asset_content(ctx, arguments),
        "set_frame_structure" => set_frame_structure(ctx, arguments),
        "move_assets" => move_assets(ctx, arguments),
        "delete_assets" => delete_assets(ctx, arguments),
        "restore_assets" => restore_assets(ctx, arguments),
        "export_assets" => export_assets(ctx, arguments),
        "find_similar" => find_similar(ctx, arguments),
        "manage_candidates" => manage_candidates(ctx, arguments),
        "cancel_job" => cancel_job(ctx, arguments),
        "get_capabilities" => get_capabilities(ctx, arguments),
        "get_rights" => get_rights(ctx, arguments),
        "inspect_content" => inspect_content(ctx, arguments),
        _ => Err(CoreError::Api(unknown_tool_error(name))),
    }
}
