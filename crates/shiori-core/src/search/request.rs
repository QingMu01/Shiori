//! Parsing of `assets.search` and preview request parameters.

use serde_json::Value;
use shiori_api::{
    ApiError, DEFAULT_SEARCH_LIMIT, ErrorCode, MAX_SEARCH_LIMIT, PreviewBackground, PreviewKind,
    SearchFilters, SearchParams, SearchResultLevel,
};

use super::filter_parse::parse_filters;
use super::invalid;

// ---------------------------------------------------------------------------
// Request parsing
// ---------------------------------------------------------------------------
pub(crate) struct ParsedPreview {
    pub(crate) kind: PreviewKind,
    pub(crate) background: PreviewBackground,
    pub(crate) inline: bool,
    pub(crate) columns: Option<u32>,
    pub(crate) max_size: Option<u32>,
}

pub(super) struct ParsedSearch {
    pub(super) query: Option<String>,
    pub(super) filters: SearchFilters,
    pub(super) limit: u32,
    pub(super) cursor: Option<String>,
    pub(super) preview: Option<ParsedPreview>,
    pub(super) result_level: SearchResultLevel,
}

pub(crate) fn parse_preview_request(raw: &Value) -> Result<ParsedPreview, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "preview must be an object",
            "preview",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "kind" | "background" | "inline" | "columns" | "max_size"
        ) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("unknown preview field `{key}`"),
            )
            .with_detail("field", key.clone())
            .with_detail("reason", "unknown_field"));
        }
    }
    let kind_value = object
        .get("kind")
        .ok_or_else(|| invalid("missing field `kind` in preview", "kind", "missing_field"))?;
    let Some(kind_text) = kind_value.as_str() else {
        return Err(invalid(
            "preview kind must be a string",
            "kind",
            "invalid_type",
        ));
    };
    let kind = match kind_text {
        "contact_sheet" => PreviewKind::ContactSheet,
        "filmstrip" => PreviewKind::Filmstrip,
        _ => {
            return Err(invalid(
                "preview kind must be contact_sheet or filmstrip",
                "kind",
                "invalid_value",
            ));
        }
    };
    let background = match object.get("background") {
        None => PreviewBackground::Checkerboard,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "preview background must be a string",
                    "background",
                    "invalid_type",
                ));
            };
            match text {
                "checkerboard" => PreviewBackground::Checkerboard,
                "light" => PreviewBackground::Light,
                "dark" => PreviewBackground::Dark,
                _ => {
                    return Err(invalid(
                        "invalid preview background",
                        "background",
                        "invalid_value",
                    ));
                }
            }
        }
    };
    let inline = match object.get("inline") {
        None => false,
        Some(value) => {
            let Some(flag) = value.as_bool() else {
                return Err(invalid(
                    "preview inline must be a boolean",
                    "inline",
                    "invalid_type",
                ));
            };
            flag
        }
    };
    let columns = match object.get("columns") {
        None => None,
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(invalid(
                    "preview columns must be an integer",
                    "columns",
                    "invalid_type",
                ));
            };
            if !(1..=16).contains(&number) {
                return Err(invalid(
                    "columns must be between 1 and 16",
                    "columns",
                    "out_of_range",
                ));
            }
            Some(number as u32)
        }
    };
    let max_size = match object.get("max_size") {
        None => None,
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(invalid(
                    "preview max_size must be an integer",
                    "max_size",
                    "invalid_type",
                ));
            };
            let size = u32::try_from(number).map_err(|_| {
                invalid(
                    format!(
                        "max_size must be between {} and {}",
                        shiori_api::MIN_PREVIEW_MAX_SIZE,
                        shiori_api::MAX_PREVIEW_MAX_SIZE
                    ),
                    "max_size",
                    "out_of_range",
                )
                .with_detail("min", shiori_api::MIN_PREVIEW_MAX_SIZE)
                .with_detail("max", shiori_api::MAX_PREVIEW_MAX_SIZE)
            })?;
            Some(crate::preview::thumbnail::validate_max_size(size)?)
        }
    };
    if kind == PreviewKind::Filmstrip && columns.is_some() {
        return Err(invalid(
            "columns is only allowed for contact_sheet previews",
            "columns",
            "columns_not_allowed",
        ));
    }
    Ok(ParsedPreview {
        kind,
        background,
        inline,
        columns: if kind == PreviewKind::ContactSheet {
            Some(columns.unwrap_or(4))
        } else {
            None
        },
        max_size,
    })
}

pub(super) fn parse_search_params(values: &Value) -> Result<ParsedSearch, ApiError> {
    let Some(object) = values.as_object() else {
        return Err(
            crate::process::params::invalid_params("params must be an object")
                .with_detail("field", "params"),
        );
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "query" | "filters" | "limit" | "cursor" | "preview" | "result_level"
        ) {
            return Err(crate::process::params::unknown_field(
                key,
                "assets.search params",
            ));
        }
    }
    let query = match object.get("query") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(invalid("query must be a string", "query", "invalid_type"));
        }
    };
    let filters = match object.get("filters") {
        None => SearchFilters::default(),
        Some(value) => parse_filters(value)?,
    };
    let limit = match object.get("limit") {
        None => DEFAULT_SEARCH_LIMIT,
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(invalid("limit must be an integer", "limit", "invalid_type"));
            };
            if number == 0 || number > MAX_SEARCH_LIMIT as u64 {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("limit must be between 1 and {MAX_SEARCH_LIMIT}"),
                )
                .with_detail("field", "limit")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", MAX_SEARCH_LIMIT));
            }
            number as u32
        }
    };
    let cursor = match object.get("cursor") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(invalid("cursor must be a string", "cursor", "invalid_type"));
        }
    };
    let preview = match object.get("preview") {
        None => None,
        Some(value) => Some(parse_preview_request(value)?),
    };
    let result_level = match object.get("result_level") {
        None => SearchResultLevel::Asset,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "result_level must be a string",
                    "result_level",
                    "invalid_type",
                ));
            };
            match text {
                "asset" => SearchResultLevel::Asset,
                "frame" => SearchResultLevel::Frame,
                _ => {
                    return Err(invalid(
                        "result_level must be asset or frame",
                        "result_level",
                        "invalid_value",
                    ));
                }
            }
        }
    };
    // Validate DTO deserialization too so any future DTO drift is caught.
    let _: SearchParams =
        serde_json::from_value(values.clone()).map_err(crate::process::params::map_serde_error)?;
    Ok(ParsedSearch {
        query,
        filters,
        limit,
        cursor,
        preview,
        result_level,
    })
}
