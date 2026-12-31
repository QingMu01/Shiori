//! Argument rules beyond the JSON schema (mutually exclusive modes,
//! cross-field dependencies) for the tools that need them.

use serde_json::{Map, Value};
use shiori_api::ApiError;

use super::validate::{forbid_field, invalid, require_field, validate_idempotency_key};

pub(super) fn validate_get_assets(arguments: &Value) -> Result<(), ApiError> {
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let has_candidate = object.contains_key("candidate_set_id");
    let has_indexes = object.contains_key("candidate_indexes");
    if has_candidate {
        if object.contains_key("items") {
            return Err(invalid(
                "items cannot be combined with candidate_set_id".to_string(),
                "items",
                "invalid_value",
            ));
        }
        return Ok(());
    }
    if has_indexes {
        return Err(invalid(
            "candidate_indexes requires candidate_set_id".to_string(),
            "candidate_set_id",
            "missing_field",
        ));
    }
    if !object.contains_key("items") {
        return Err(invalid(
            "missing required argument `items`".to_string(),
            "items",
            "missing_field",
        ));
    }
    Ok(())
}

fn validate_model_selector_aliases(
    object: &Map<String, Value>,
    field: &str,
) -> Result<(), ApiError> {
    if object.contains_key("view") && object.contains_key("views") {
        return Err(invalid(
            format!("`{field}.view` cannot be combined with `{field}.views`"),
            &format!("{field}.view"),
            "invalid_value",
        ));
    }
    if object.contains_key("time_ms") && object.contains_key("sample_ms") {
        return Err(invalid(
            format!("`{field}.time_ms` cannot be combined with `{field}.sample_ms`"),
            &format!("{field}.time_ms"),
            "invalid_value",
        ));
    }
    Ok(())
}

pub(super) fn validate_get_previews(arguments: &Value) -> Result<(), ApiError> {
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let has_candidate_set = object.contains_key("candidate_set_id");
    let has_candidate_index = object.contains_key("candidate_index");
    let kind = object.get("kind").and_then(Value::as_str);
    let has_model = object.contains_key("model");
    if kind == Some("model") || has_model {
        if kind != Some("model") {
            return Err(invalid(
                "model previews require kind=model".to_string(),
                "kind",
                "invalid_value",
            ));
        }
        if object.contains_key("timed") {
            return Err(invalid(
                "timed and model preview modes are mutually exclusive".to_string(),
                "timed",
                "invalid_value",
            ));
        }
        if has_candidate_set || has_candidate_index {
            return Err(invalid(
                "model previews require asset_id and cannot use candidate references".to_string(),
                "candidate_set_id",
                "invalid_value",
            ));
        }
        for forbidden in ["sequence", "frame_key", "frame_selector"] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with model"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        if !object.contains_key("asset_id") {
            return Err(invalid(
                "missing required argument `asset_id`".to_string(),
                "asset_id",
                "missing_field",
            ));
        }
        if let Some(model) = object.get("model").and_then(Value::as_object) {
            validate_model_selector_aliases(model, "model")?;
        }
        return Ok(());
    }
    if let Some(timed) = object.get("timed").and_then(Value::as_object) {
        if has_candidate_set || has_candidate_index {
            return Err(invalid(
                "timed previews require asset_id and cannot use candidate references".to_string(),
                "candidate_set_id",
                "invalid_value",
            ));
        }
        if !object.contains_key("asset_id") {
            return Err(invalid(
                "missing required argument `asset_id`".to_string(),
                "asset_id",
                "missing_field",
            ));
        }
        for forbidden in ["sequence", "frame_key", "frame_selector"] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with timed"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        match kind {
            Some("filmstrip" | "contact_sheet") => {}
            _ => {
                return Err(invalid(
                    "timed preview kind must be filmstrip or contact_sheet".to_string(),
                    "kind",
                    "invalid_value",
                ));
            }
        }
        let _ = timed;
        return Ok(());
    }
    if has_candidate_set || has_candidate_index {
        if !has_candidate_set {
            return Err(invalid(
                "missing required argument `candidate_set_id`".to_string(),
                "candidate_set_id",
                "missing_field",
            ));
        }
        if !has_candidate_index {
            return Err(invalid(
                "missing required argument `candidate_index`".to_string(),
                "candidate_index",
                "missing_field",
            ));
        }
        for forbidden in ["asset_id", "version_id"] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with candidate_set_id"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        return Ok(());
    }
    if !object.contains_key("asset_id") {
        return Err(invalid(
            "missing required argument `asset_id`".to_string(),
            "asset_id",
            "missing_field",
        ));
    }
    Ok(())
}

pub(super) fn validate_find_similar(arguments: &Value) -> Result<(), ApiError> {
    let Some(reference) = arguments.get("reference").and_then(Value::as_object) else {
        return Ok(());
    };
    let has_asset = reference.contains_key("asset_id");
    let has_candidate_set = reference.contains_key("candidate_set_id");
    let has_index = reference.contains_key("index");
    let invalid_reference = || {
        invalid(
            "reference must provide asset_id or candidate_set_id with index".to_string(),
            "reference",
            "invalid_reference",
        )
    };
    if has_candidate_set || has_index {
        if !(has_candidate_set && has_index) {
            return Err(invalid_reference());
        }
        if has_asset
            || reference.contains_key("version_id")
            || reference.contains_key("sequence_name")
            || reference.contains_key("frame_key")
            || reference.contains_key("track_id")
            || reference.contains_key("time_ms")
        {
            return Err(invalid_reference());
        }
        return Ok(());
    }
    if has_asset {
        return Ok(());
    }
    Err(invalid_reference())
}

pub(super) fn validate_manage_candidates(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let Some(action) = object.get("action").and_then(Value::as_str) else {
        return Ok(());
    };
    let allowed: &[&str] = match action {
        "create" => &[
            "action",
            "library",
            "name",
            "capacity",
            "ttl_seconds",
            "items",
            "idempotency_key",
        ],
        "get" => &["action", "library", "candidate_set_id", "include_assets"],
        "update" => &[
            "action",
            "library",
            "candidate_set_id",
            "expected_revision",
            "name",
            "capacity",
            "ttl_seconds",
            "mode",
            "items",
            "idempotency_key",
        ],
        "delete" => &["action", "library", "candidate_set_id", "idempotency_key"],
        "list" => &["action", "library", "include_assets"],
        "preview" => &[
            "action",
            "library",
            "candidate_set_id",
            "index",
            "kind",
            "sequence",
            "frame_key",
            "frame_selector",
            "background",
            "columns",
        ],
        _ => return Ok(()),
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(
                format!("unknown argument `{key}` for `{action}`"),
                key,
                "unknown_field",
            ));
        }
    }
    match action {
        "get" | "update" | "delete" => require_field(object, "candidate_set_id", "")?,
        "preview" => {
            require_field(object, "candidate_set_id", "")?;
            require_field(object, "index", "")?;
            require_field(object, "kind", "")?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn validate_update_metadata(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let candidate_mode = arguments
        .as_object()
        .is_some_and(|object| object.contains_key("candidate_set_id"));
    let Some(items) = arguments.get("items").and_then(Value::as_array) else {
        return Ok(());
    };
    if candidate_mode {
        for (index, item) in items.iter().enumerate() {
            let Some(object) = item.as_object() else {
                continue;
            };
            let prefix = format!("items[{index}]");
            require_field(object, "index", &prefix)?;
            require_field(object, "patch", &prefix)?;
            for forbidden in [
                "asset_id",
                "expected_metadata_revision",
                "expected_version",
                "revert_to",
                "fields",
            ] {
                forbid_field(object, forbidden, &prefix)?;
            }
        }
        return Ok(());
    }
    let mut action: Option<&str> = None;
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            continue;
        };
        let prefix = format!("items[{index}]");
        forbid_field(object, "index", &prefix)?;
        require_field(object, "asset_id", &prefix)?;
        require_field(object, "expected_metadata_revision", &prefix)?;
        let has_patch = object.contains_key("patch");
        let has_revert = object.contains_key("revert_to");
        match (has_patch, has_revert) {
            (true, true) => {
                return Err(invalid(
                    format!("`{prefix}` must carry only one of patch or revert_to"),
                    &format!("{prefix}.patch"),
                    "invalid_value",
                ));
            }
            (false, false) => {
                return Err(invalid(
                    format!("`{prefix}` must carry one of patch or revert_to"),
                    &format!("{prefix}.patch"),
                    "invalid_value",
                ));
            }
            _ => {}
        }
        if has_patch {
            if object.contains_key("fields") {
                return Err(invalid(
                    format!("`{prefix}.fields` is only allowed with revert_to"),
                    &format!("{prefix}.fields"),
                    "invalid_value",
                ));
            }
            if action == Some("revert_to") {
                return Err(invalid(
                    "all items must use the same action (patch or revert_to)".to_string(),
                    "items",
                    "invalid_value",
                ));
            }
            action = Some("patch");
        } else {
            if object.contains_key("mode") {
                return Err(invalid(
                    format!("`{prefix}.mode` is only allowed with patch"),
                    &format!("{prefix}.mode"),
                    "invalid_value",
                ));
            }
            if action == Some("patch") {
                return Err(invalid(
                    "all items must use the same action (patch or revert_to)".to_string(),
                    "items",
                    "invalid_value",
                ));
            }
            action = Some("revert_to");
        }
    }
    Ok(())
}

pub(super) fn validate_update_collections(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(operations) = arguments.get("operations").and_then(Value::as_array) else {
        return Ok(());
    };
    for (index, operation) in operations.iter().enumerate() {
        let Some(object) = operation.as_object() else {
            continue;
        };
        let Some(op) = object.get("op").and_then(Value::as_str) else {
            continue;
        };
        let require = |name: &str| -> Result<(), ApiError> {
            if object.contains_key(name) {
                Ok(())
            } else {
                let field = format!("operations[{index}].{name}");
                Err(invalid(
                    format!("missing required argument `{field}`"),
                    &field,
                    "missing_field",
                ))
            }
        };
        let forbid = |name: &str| -> Result<(), ApiError> {
            if object.contains_key(name) {
                let field = format!("operations[{index}].{name}");
                Err(invalid(
                    format!("unknown argument `{field}` for `{op}`"),
                    &field,
                    "unknown_field",
                ))
            } else {
                Ok(())
            }
        };
        match op {
            "create" => {
                require("name")?;
                forbid("collection_id")?;
                forbid("expected_revision")?;
                forbid("asset_ids")?;
            }
            "rename" => {
                require("collection_id")?;
                if !object.contains_key("name") && !object.contains_key("description") {
                    let field = format!("operations[{index}].name");
                    return Err(invalid(
                        format!("`{field}` or description is required"),
                        &field,
                        "missing_field",
                    ));
                }
                forbid("asset_ids")?;
            }
            "delete" => {
                require("collection_id")?;
                forbid("name")?;
                forbid("description")?;
                forbid("asset_ids")?;
            }
            "add_members" | "remove_members" => {
                require("collection_id")?;
                require("asset_ids")?;
                forbid("name")?;
                forbid("description")?;
                forbid("expected_revision")?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn validate_import_assets(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    if object.contains_key("draft_id") {
        for forbidden in [
            "root_id",
            "upload_id",
            "manifest",
            "dry_run",
            "preview_options",
        ] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with draft_id"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        return Ok(());
    }
    if !object.contains_key("manifest") {
        return Err(invalid(
            "missing required argument `manifest`".to_string(),
            "manifest",
            "missing_field",
        ));
    }
    match (
        object.contains_key("root_id"),
        object.contains_key("upload_id"),
    ) {
        (true, true) => Err(invalid(
            "root_id and upload_id are mutually exclusive".to_string(),
            "upload_id",
            "invalid_value",
        )),
        (false, false) => Err(invalid(
            "one of root_id or upload_id is required".to_string(),
            "root_id",
            "missing_field",
        )),
        _ => Ok(()),
    }
}

pub(super) fn validate_replace_asset_content(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    match (
        object.contains_key("root_id"),
        object.contains_key("upload_id"),
    ) {
        (true, true) => {
            return Err(invalid(
                "root_id and upload_id are mutually exclusive".to_string(),
                "upload_id",
                "invalid_value",
            ));
        }
        (false, false) => {
            return Err(invalid(
                "one of root_id or upload_id is required".to_string(),
                "root_id",
                "missing_field",
            ));
        }
        _ => {}
    }
    if object.contains_key("frame_structure")
        && object.get("reuse_frame_structure").and_then(Value::as_bool) == Some(true)
    {
        return Err(invalid(
            "frame_structure cannot be combined with reuse_frame_structure=true".to_string(),
            "reuse_frame_structure",
            "conflicting_frame_structure_options",
        ));
    }
    Ok(())
}

pub(super) fn validate_inspect_content(arguments: &Value) -> Result<(), ApiError> {
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let Some(action) = object.get("action").and_then(Value::as_str) else {
        return Ok(());
    };
    let allowed: &[&str] = match action {
        "formats" => &["action", "library"],
        "inspect" => &[
            "action",
            "library",
            "asset_id",
            "version_id",
            "include_units",
            "units_limit",
            "units_cursor",
        ],
        "units" => &[
            "action",
            "library",
            "asset_id",
            "version_id",
            "kind",
            "limit",
            "cursor",
        ],
        "read_unit" => &[
            "action",
            "library",
            "asset_id",
            "version_id",
            "unit_id",
            "offset",
            "max_chars",
        ],
        "preview" => &[
            "action",
            "library",
            "asset_id",
            "version_id",
            "unit_id",
            "page",
            "time_ms",
            "max_chars",
            "limit",
            "kind",
            "selector",
        ],
        "audition" => &[
            "action",
            "library",
            "asset_id",
            "version_id",
            "track_id",
            "start_ms",
            "end_ms",
            "duration_ms",
            "sample_rate_hz",
            "channels",
            "inline",
        ],
        _ => return Ok(()),
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(
                format!("unknown argument `{key}` for `{action}`"),
                key,
                "unknown_field",
            ));
        }
    }
    match action {
        "inspect" | "units" | "preview" => require_field(object, "asset_id", "")?,
        "read_unit" => {
            require_field(object, "asset_id", "")?;
            require_field(object, "unit_id", "")?;
        }
        "audition" => {
            require_field(object, "asset_id", "")?;
            require_field(object, "start_ms", "")?;
        }
        _ => {}
    }
    if action == "preview"
        && let Some(selector) = object.get("selector").and_then(Value::as_object)
    {
        validate_model_selector_aliases(selector, "selector")?;
    }
    Ok(())
}
