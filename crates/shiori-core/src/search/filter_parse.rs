//! Filter parsing and validation (`SearchFilters`).

use serde_json::Value;
use shiori_api::{
    ApiError, AssetClass, ErrorCode, FrameStructureMode, RightsField, RightsReviewStatus,
    RightsStatus, SearchFilters,
};

use super::invalid;
use crate::assets;

const MISSING_FIELD_NAMES: &[&str] = &[
    "title",
    "summary",
    "description",
    "category",
    "series",
    "applicable_scenes",
    "avoid_scenes",
    "notes",
    "tags",
    "relations",
    "collections",
];

// ---------------------------------------------------------------------------
// Filter validation and matching
// ---------------------------------------------------------------------------
fn parse_string_list(value: &Value, field: &str) -> Result<Vec<String>, ApiError> {
    let Some(items) = value.as_array() else {
        return Err(invalid(
            format!("{field} must be an array of strings"),
            field,
            "invalid_type",
        ));
    };
    let mut output = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(invalid(
                format!("{field} must be an array of strings"),
                field,
                "invalid_type",
            ));
        };
        output.push(text.to_string());
    }
    Ok(output)
}

fn parse_positive_u32(value: &Value, field: &str) -> Result<u32, ApiError> {
    let Some(number) = value.as_u64() else {
        return Err(invalid(
            format!("{field} must be a positive integer"),
            field,
            "invalid_type",
        ));
    };
    if number == 0 || number > u32::MAX as u64 {
        return Err(invalid(
            format!("{field} must be a positive integer"),
            field,
            "out_of_range",
        ));
    }
    Ok(number as u32)
}

fn parse_enum_string<T>(
    value: &Value,
    field: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<T, ApiError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(
            format!("{field} must be a string"),
            field,
            "invalid_type",
        ));
    };
    parse(text).ok_or_else(|| invalid(format!("invalid value for {field}"), field, "invalid_value"))
}

fn parse_asset_class_text(text: &str) -> Option<AssetClass> {
    assets::parse_asset_class(text)
}

fn parse_mode_text(text: &str) -> Option<FrameStructureMode> {
    match text {
        "single" => Some(FrameStructureMode::Single),
        "grid" => Some(FrameStructureMode::Grid),
        "explicit" => Some(FrameStructureMode::Explicit),
        "files" => Some(FrameStructureMode::Files),
        _ => None,
    }
}

pub(crate) fn parse_filters(raw: &Value) -> Result<SearchFilters, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "filters must be an object",
            "filters",
            "invalid_type",
        ));
    };
    let mut filters = SearchFilters::default();
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_class"
                | "mime"
                | "format_id"
                | "format_subtype"
                | "model_family"
                | "model_action"
                | "model_skin"
                | "model_expression"
                | "model_material"
                | "model_motion_group"
                | "width"
                | "height"
                | "cell_size"
                | "transparent"
                | "has_alpha_channel"
                | "frame_structure_mode"
                | "slot_count"
                | "playback_frame_count"
                | "fps"
                | "loop"
                | "missing_fields"
                | "tags"
                | "collection_ids"
                | "series"
                | "category"
                | "rights_status"
                | "rights_review_status"
                | "rights_license_scope"
                | "rights_responsible_party"
                | "rights_missing_fields"
        ) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("unknown search filter field `{key}`"),
            )
            .with_detail("field", key.as_str())
            .with_detail("reason", "unknown_field"));
        }
    }
    if let Some(value) = object.get("asset_class") {
        filters.asset_class = Some(parse_enum_string(
            value,
            "asset_class",
            parse_asset_class_text,
        )?);
    }
    if let Some(value) = object.get("mime") {
        let Some(text) = value.as_str() else {
            return Err(invalid("mime must be a string", "mime", "invalid_type"));
        };
        if text.is_empty() {
            return Err(invalid("mime must not be empty", "mime", "invalid_value"));
        }
        filters.mime = Some(text.to_string());
    }
    for (key, slot) in [
        ("format_id", &mut filters.format_id),
        ("format_subtype", &mut filters.format_subtype),
        ("model_family", &mut filters.model_family),
        ("model_action", &mut filters.model_action),
        ("model_skin", &mut filters.model_skin),
        ("model_expression", &mut filters.model_expression),
        ("model_material", &mut filters.model_material),
        ("model_motion_group", &mut filters.model_motion_group),
    ] {
        if let Some(value) = object.get(key) {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    format!("{key} must be a string"),
                    key,
                    "invalid_type",
                ));
            };
            if text.is_empty() {
                return Err(invalid(
                    format!("{key} must not be empty"),
                    key,
                    "invalid_value",
                ));
            }
            *slot = Some(text.to_string());
        }
    }
    if let Some(value) = object.get("width") {
        filters.width = Some(parse_positive_u32(value, "width")?);
    }
    if let Some(value) = object.get("height") {
        filters.height = Some(parse_positive_u32(value, "height")?);
    }
    if let Some(value) = object.get("cell_size") {
        let Some(cell) = value.as_object() else {
            return Err(invalid(
                "cell_size must be an object",
                "cell_size",
                "invalid_type",
            ));
        };
        for key in cell.keys() {
            if !matches!(key.as_str(), "width" | "height") {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("unknown field `{key}` in cell_size"),
                )
                .with_detail("field", format!("cell_size.{key}"))
                .with_detail("reason", "unknown_field"));
            }
        }
        let width_value = cell.get("width").ok_or_else(|| {
            invalid(
                "missing field `width` in cell_size",
                "cell_size.width",
                "missing_field",
            )
        })?;
        let height_value = cell.get("height").ok_or_else(|| {
            invalid(
                "missing field `height` in cell_size",
                "cell_size.height",
                "missing_field",
            )
        })?;
        let width = parse_positive_u32(width_value, "cell_size.width")?;
        let height = parse_positive_u32(height_value, "cell_size.height")?;
        filters.cell_size = Some(shiori_api::Size { width, height });
    }
    if let Some(value) = object.get("transparent") {
        let Some(flag) = value.as_bool() else {
            return Err(invalid(
                "transparent must be a boolean",
                "transparent",
                "invalid_type",
            ));
        };
        filters.transparent = Some(flag);
    }
    if let Some(value) = object.get("has_alpha_channel") {
        let Some(flag) = value.as_bool() else {
            return Err(invalid(
                "has_alpha_channel must be a boolean",
                "has_alpha_channel",
                "invalid_type",
            ));
        };
        filters.has_alpha_channel = Some(flag);
    }
    if let Some(value) = object.get("frame_structure_mode") {
        filters.frame_structure_mode = Some(parse_enum_string(
            value,
            "frame_structure_mode",
            parse_mode_text,
        )?);
    }
    if let Some(value) = object.get("slot_count") {
        filters.slot_count = Some(parse_positive_u32(value, "slot_count")?);
    }
    if let Some(value) = object.get("playback_frame_count") {
        filters.playback_frame_count = Some(parse_positive_u32(value, "playback_frame_count")?);
    }
    if let Some(value) = object.get("fps") {
        let Some(number) = value.as_f64() else {
            return Err(invalid("fps must be a number", "fps", "invalid_type"));
        };
        if !number.is_finite() || number <= 0.0 {
            return Err(invalid("fps must be greater than 0", "fps", "out_of_range"));
        }
        filters.fps = Some(number);
    }
    if let Some(value) = object.get("loop") {
        let Some(flag) = value.as_bool() else {
            return Err(invalid("loop must be a boolean", "loop", "invalid_type"));
        };
        filters.loop_play = Some(flag);
    }
    if let Some(value) = object.get("missing_fields") {
        let names = parse_string_list(value, "missing_fields")?;
        for name in &names {
            if !MISSING_FIELD_NAMES.contains(&name.as_str()) {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("unknown missing_fields field `{name}`"),
                )
                .with_detail("field", "missing_fields")
                .with_detail("reason", "invalid_value")
                .with_detail("value", name.clone()));
            }
        }
        filters.missing_fields = Some(names);
    }
    if let Some(value) = object.get("tags") {
        filters.tags = Some(parse_string_list(value, "tags")?);
    }
    if let Some(value) = object.get("collection_ids") {
        let ids = parse_string_list(value, "collection_ids")?;
        if ids.is_empty() || ids.len() > 50 {
            return Err(invalid(
                "collection_ids must contain between 1 and 50 entries",
                "collection_ids",
                "out_of_range",
            ));
        }
        filters.collection_ids = Some(ids);
    }
    if let Some(value) = object.get("series") {
        let Some(text) = value.as_str() else {
            return Err(invalid("series must be a string", "series", "invalid_type"));
        };
        filters.series = Some(text.to_string());
    }
    if let Some(value) = object.get("category") {
        let Some(text) = value.as_str() else {
            return Err(invalid(
                "category must be a string",
                "category",
                "invalid_type",
            ));
        };
        filters.category = Some(text.to_string());
    }
    if let Some(value) = object.get("rights_status") {
        let Some(text) = value.as_str() else {
            return Err(invalid(
                "rights_status must be a string",
                "rights_status",
                "invalid_type",
            ));
        };
        filters.rights_status = Some(match text {
            "valid" => RightsStatus::Valid,
            "expired" => RightsStatus::Expired,
            "unknown" => RightsStatus::Unknown,
            _ => {
                return Err(invalid(
                    "rights_status must be valid, expired or unknown",
                    "rights_status",
                    "invalid_value",
                ));
            }
        });
    }
    if let Some(value) = object.get("rights_review_status") {
        let Some(text) = value.as_str() else {
            return Err(invalid(
                "rights_review_status must be a string",
                "rights_review_status",
                "invalid_type",
            ));
        };
        filters.rights_review_status = Some(match text {
            "unknown" => RightsReviewStatus::Unknown,
            "unreviewed" => RightsReviewStatus::Unreviewed,
            "accepted" => RightsReviewStatus::Accepted,
            "rejected" => RightsReviewStatus::Rejected,
            _ => {
                return Err(invalid(
                    "rights_review_status must be unknown, unreviewed, accepted or rejected",
                    "rights_review_status",
                    "invalid_value",
                ));
            }
        });
    }
    for (key, slot) in [
        ("rights_license_scope", &mut filters.rights_license_scope),
        (
            "rights_responsible_party",
            &mut filters.rights_responsible_party,
        ),
    ] {
        if let Some(value) = object.get(key) {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    format!("{key} must be a string"),
                    key,
                    "invalid_type",
                ));
            };
            if text.trim().is_empty() {
                return Err(invalid(
                    format!("{key} must not be empty"),
                    key,
                    "invalid_value",
                ));
            }
            *slot = Some(text.to_string());
        }
    }
    if let Some(value) = object.get("rights_missing_fields") {
        let names = parse_string_list(value, "rights_missing_fields")?;
        for name in &names {
            if RightsField::parse_text(name).is_none() {
                return Err(invalid(
                    format!("unknown rights_missing_fields field `{name}`"),
                    "rights_missing_fields",
                    "invalid_value",
                )
                .with_detail("value", name.clone()));
            }
        }
        filters.rights_missing_fields = Some(names);
    }
    Ok(filters)
}
