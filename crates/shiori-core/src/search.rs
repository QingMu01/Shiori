//! Read-only retrieval: `assets.search` and `facets.list` (contract §8.14,
//! §8.15).
//!
//! Authoritative lifecycle/version/metadata rows are loaded first so trashed,
//! purged and superseded versions never enter the candidate set even when the
//! derived lexical index lags or is paused. The index is a rebuildable derived
//! projection; stale or missing rows fall back to the authoritative document
//! constructed on the fly.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, DEFAULT_SEARCH_LIMIT, ErrorCode, FacetField, FacetValue, FacetValueType,
    FacetsListResult, FileRole, FrameStructureMode, HitReason, HitReasonKind, InlinePreview,
    LifecycleState, MAX_SEARCH_LIMIT, MetadataFields, PreviewBackground, PreviewKind,
    PreviewManifest, PreviewRef, ProcessingState, ProcessingStatus, RetrievalCoverage,
    RetrievalInfo, RetrievalMode, SearchCard, SearchFacts, SearchFilters, SearchInterpretation,
    SearchParams, SearchResult, SequenceView,
};

use crate::assets::{self, VersionRow};
use crate::auth::sha256_hex;
use crate::db;
use crate::derived;
use crate::params;
use crate::preview::{self, PreviewIdentityInput, PreviewInput};
use crate::processor;
use crate::state::CoreState;
use crate::store;
use crate::time::now_rfc3339;

const SEARCH_CURSOR_VERSION: u32 = 1;
const MAX_INLINE_PREVIEW_BASE64_BYTES: usize = 16 * 1024 * 1024;
const LOW_CONFIDENCE_SCORE: i64 = 500;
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
];
const FACET_FIELD_NAMES: &[&str] = &[
    "asset_class",
    "mime",
    "frame_structure_mode",
    "transparent",
    "has_alpha_channel",
    "slot_count",
    "playback_frame_count",
    "fps",
    "loop",
    "tags",
];

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

#[derive(Debug, Clone)]
struct AliasGroup {
    canonical: String,
    aliases: Vec<String>,
}

impl AliasGroup {
    fn all_forms(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.canonical.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    fn matches_normalized(&self, needle: &str) -> bool {
        self.all_forms().any(|form| normalize_text(form) == needle)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LexicalDoc {
    filename: String,
    title: String,
    summary: String,
    description: String,
    tags: Vec<String>,
    aliases: Vec<String>,
}

#[derive(Debug, Clone)]
struct Candidate {
    asset_id: String,
    asset_class: AssetClass,
    metadata: MetadataFields,
    version: VersionRow,
    doc: LexicalDoc,
    search_index_state: ProcessingState,
}

struct Snapshot {
    candidates: Vec<Candidate>,
    aliases: Vec<AliasGroup>,
    derived_paused: bool,
    index_generation: u64,
    total_active: u64,
    lexical_indexed: u64,
}

fn load_alias_groups(conn: &Connection) -> Result<Vec<AliasGroup>, ApiError> {
    let mut statement = db::map_db(
        "controlled terms prepare",
        conn.prepare("SELECT canonical, aliases_json FROM controlled_terms ORDER BY canonical ASC"),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("controlled terms query", rows)?;
    let mut groups = Vec::with_capacity(rows.len());
    for (canonical, aliases_json) in rows {
        let aliases: Vec<String> = serde_json::from_str(&aliases_json)
            .map_err(|error| db::internal_error("controlled terms decode", error))?;
        groups.push(AliasGroup { canonical, aliases });
    }
    Ok(groups)
}

fn collect_tag_aliases(tag: &str, groups: &[AliasGroup], output: &mut Vec<String>) {
    let normalized = normalize_text(tag);
    if normalized.is_empty() {
        return;
    }
    for group in groups {
        if group.matches_normalized(&normalized) {
            for form in group.all_forms() {
                let text = form.trim();
                if !text.is_empty() && normalize_text(text) != normalized {
                    output.push(text.to_string());
                }
            }
        }
    }
}

fn build_lexical_doc(
    filename: String,
    metadata: &MetadataFields,
    groups: &[AliasGroup],
) -> LexicalDoc {
    let mut aliases = Vec::new();
    for tag in &metadata.tags {
        collect_tag_aliases(tag, groups, &mut aliases);
    }
    let mut seen = HashSet::new();
    aliases.retain(|alias| seen.insert(normalize_text(alias)));
    LexicalDoc {
        filename,
        title: metadata.title.clone().unwrap_or_default(),
        summary: metadata.summary.clone().unwrap_or_default(),
        description: metadata.description.clone().unwrap_or_default(),
        tags: metadata.tags.clone(),
        aliases,
    }
}

fn primary_filename(version: &VersionRow) -> String {
    version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .map(|file_ref| file_ref.name.clone())
        .unwrap_or_default()
}

#[allow(clippy::type_complexity)]
fn load_snapshot(conn: &Connection) -> Result<Snapshot, ApiError> {
    let aliases = load_alias_groups(conn)?;
    let derived_paused = derived::derived_paused_conn(conn)?;
    let index_generation = store::get_setting(conn, "index_generation")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);

    let index_rows: Vec<(
        String,
        String,
        i64,
        String,
        String,
        String,
        String,
        String,
        String,
    )> = {
        let mut statement = db::map_db(
            "search documents prepare",
            conn.prepare(
                "SELECT asset_id, version_id, metadata_revision, filename, title, summary,
                        description, tags_json, aliases_json
                 FROM search_documents ORDER BY asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("search documents query", rows)?
    };
    let mut index_docs: HashMap<String, (String, u64, LexicalDoc)> =
        HashMap::with_capacity(index_rows.len());
    for (
        asset_id,
        version_id,
        metadata_revision,
        filename,
        title,
        summary,
        description,
        tags_json,
        aliases_json,
    ) in index_rows
    {
        let tags: Vec<String> = serde_json::from_str(&tags_json)
            .map_err(|error| db::internal_error("search tags decode", error))?;
        let doc_aliases: Vec<String> = serde_json::from_str(&aliases_json)
            .map_err(|error| db::internal_error("search aliases decode", error))?;
        index_docs.insert(
            asset_id,
            (
                version_id,
                metadata_revision.max(0) as u64,
                LexicalDoc {
                    filename,
                    title,
                    summary,
                    description,
                    tags,
                    aliases: doc_aliases,
                },
            ),
        );
    }

    let asset_ids: Vec<String> = {
        let mut statement = db::map_db(
            "active asset ids prepare",
            conn.prepare(
                "SELECT asset_id FROM assets
                 WHERE lifecycle = 'active' AND current_version_id IS NOT NULL
                 ORDER BY asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("active asset ids query", rows)?
    };

    let mut candidates = Vec::with_capacity(asset_ids.len());
    let mut lexical_indexed = 0u64;
    for asset_id in asset_ids {
        let Some(asset) = assets::load_asset(conn, &asset_id)? else {
            continue;
        };
        if asset.lifecycle != LifecycleState::Active {
            continue;
        }
        let Some(version_id) = asset.current_version_id.clone() else {
            continue;
        };
        let Some(version) = assets::load_version(conn, &version_id)? else {
            continue;
        };
        let filename = primary_filename(&version);
        let authoritative_doc = build_lexical_doc(filename, &asset.metadata, &aliases);
        let mut fresh_index = false;
        let doc = match index_docs.get(&asset_id) {
            Some((indexed_version, indexed_revision, indexed_doc))
                if *indexed_version == version.version_id
                    && *indexed_revision == asset.metadata_revision =>
            {
                fresh_index = true;
                indexed_doc.clone()
            }
            _ => authoritative_doc,
        };
        if fresh_index {
            lexical_indexed += 1;
        }
        let search_index_state = if fresh_index {
            ProcessingState::Ready
        } else if index_docs.contains_key(&asset_id) || derived_paused {
            ProcessingState::Pending
        } else {
            ProcessingState::Missing
        };
        candidates.push(Candidate {
            asset_id,
            asset_class: asset.asset_class,
            metadata: asset.metadata,
            version,
            doc,
            search_index_state,
        });
    }
    let total_active = candidates.len() as u64;
    Ok(Snapshot {
        candidates,
        aliases,
        derived_paused,
        index_generation,
        total_active,
        lexical_indexed,
    })
}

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

fn parse_filters(raw: &Value) -> Result<SearchFilters, ApiError> {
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
    Ok(filters)
}

fn filters_present(filters: &SearchFilters) -> bool {
    filters.asset_class.is_some()
        || filters.mime.is_some()
        || filters.width.is_some()
        || filters.height.is_some()
        || filters.cell_size.is_some()
        || filters.transparent.is_some()
        || filters.has_alpha_channel.is_some()
        || filters.frame_structure_mode.is_some()
        || filters.slot_count.is_some()
        || filters.playback_frame_count.is_some()
        || filters.fps.is_some()
        || filters.loop_play.is_some()
        || filters.missing_fields.is_some()
        || filters.tags.is_some()
}

fn scalar_missing(value: &Option<String>) -> bool {
    match value {
        None => true,
        Some(text) => text.trim().is_empty(),
    }
}

fn list_missing(values: &[String]) -> bool {
    values.iter().all(|item| item.trim().is_empty())
}

fn metadata_field_missing(metadata: &MetadataFields, field: &str) -> bool {
    match field {
        "title" => scalar_missing(&metadata.title),
        "summary" => scalar_missing(&metadata.summary),
        "description" => scalar_missing(&metadata.description),
        "category" => scalar_missing(&metadata.category),
        "series" => scalar_missing(&metadata.series),
        "applicable_scenes" => list_missing(&metadata.applicable_scenes),
        "avoid_scenes" => list_missing(&metadata.avoid_scenes),
        "notes" => scalar_missing(&metadata.notes),
        "tags" => list_missing(&metadata.tags),
        _ => true,
    }
}

fn has_sequence_filters(filters: &SearchFilters) -> bool {
    filters.playback_frame_count.is_some() || filters.fps.is_some() || filters.loop_play.is_some()
}

fn match_sequence<'a>(
    sequences: &'a [SequenceView],
    filters: &SearchFilters,
) -> Option<&'a SequenceView> {
    sequences.iter().find(|sequence| {
        if let Some(expected) = filters.playback_frame_count
            && sequence.frames.len() as u32 != expected
        {
            return false;
        }
        if let Some(expected) = filters.fps
            && sequence.fps != Some(expected)
        {
            return false;
        }
        if let Some(expected) = filters.loop_play
            && sequence.loop_play != expected
        {
            return false;
        }
        true
    })
}

struct FilterOutcome {
    matched: bool,
    matched_sequence: Option<String>,
    reasons: Vec<HitReason>,
}

fn filter_reason(field: &str, detail: String) -> HitReason {
    HitReason {
        kind: HitReasonKind::Filter,
        field: field.to_string(),
        detail,
    }
}

fn evaluate_filters(candidate: &Candidate, filters: &SearchFilters) -> FilterOutcome {
    let facts = &candidate.version.technical_facts;
    let summary = &candidate.version.summary;
    let mut reasons = Vec::new();

    if let Some(expected) = filters.asset_class {
        if candidate.asset_class != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "asset_class",
            format!("asset_class is {}", assets::asset_class_as_str(expected)),
        ));
    }
    if let Some(expected) = &filters.mime {
        if &facts.mime != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason("mime", format!("mime is {expected}")));
    }
    if let Some(expected) = filters.width {
        if facts.source_width != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "width",
            format!("source width is {expected}"),
        ));
    }
    if let Some(expected) = filters.height {
        if facts.source_height != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "height",
            format!("source height is {expected}"),
        ));
    }
    if let Some(cell) = filters.cell_size {
        if summary.cell_width != Some(cell.width) || summary.cell_height != Some(cell.height) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "cell_size",
            format!("cell size is {}x{}", cell.width, cell.height),
        ));
    }
    if let Some(expected) = filters.transparent {
        let has_transparency = facts.transparent_pixel_count > 0;
        if has_transparency != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let detail = if expected {
            format!(
                "contains {} transparent pixels",
                facts.transparent_pixel_count
            )
        } else {
            "has no transparent pixels".to_string()
        };
        reasons.push(filter_reason("transparent", detail));
    }
    if let Some(expected) = filters.has_alpha_channel {
        if facts.has_alpha_channel != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "has_alpha_channel",
            format!("has_alpha_channel is {expected}"),
        ));
    }
    if let Some(expected) = filters.frame_structure_mode {
        if summary.mode != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let mode = match expected {
            FrameStructureMode::Single => "single",
            FrameStructureMode::Grid => "grid",
            FrameStructureMode::Explicit => "explicit",
            FrameStructureMode::Files => "files",
        };
        reasons.push(filter_reason(
            "frame_structure_mode",
            format!("frame structure mode is {mode}"),
        ));
    }
    if let Some(expected) = filters.slot_count {
        if summary.slot_count != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "slot_count",
            format!("slot count is {expected}"),
        ));
    }
    let mut matched_sequence = None;
    if has_sequence_filters(filters) {
        let Some(sequence) = match_sequence(&candidate.version.sequences, filters) else {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        };
        matched_sequence = Some(sequence.name.clone());
        if let Some(expected) = filters.playback_frame_count {
            reasons.push(filter_reason(
                "playback_frame_count",
                format!("{} sequence has {expected} frames", sequence.name),
            ));
        }
        if let Some(expected) = filters.fps {
            reasons.push(filter_reason(
                "fps",
                format!("{} sequence has fps {expected}", sequence.name),
            ));
        }
        if let Some(expected) = filters.loop_play {
            reasons.push(filter_reason(
                "loop",
                format!("{} sequence loop is {expected}", sequence.name),
            ));
        }
    }
    if let Some(fields) = &filters.missing_fields {
        for field in fields {
            if !metadata_field_missing(&candidate.metadata, field) {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !fields.is_empty() {
            reasons.push(filter_reason(
                "missing_fields",
                format!("missing metadata fields: {}", fields.join(", ")),
            ));
        }
    }
    if let Some(tags) = &filters.tags {
        let asset_tags: BTreeSet<&str> = candidate
            .metadata
            .tags
            .iter()
            .map(|tag| tag.trim())
            .filter(|tag| !tag.is_empty())
            .collect();
        for tag in tags {
            let normalized = tag.trim();
            if !asset_tags.contains(normalized) {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !tags.is_empty() {
            let display: Vec<&str> = tags.iter().map(|tag| tag.trim()).collect();
            reasons.push(filter_reason(
                "tags",
                format!("has tags: {}", display.join(", ")),
            ));
        }
    }
    FilterOutcome {
        matched: true,
        matched_sequence,
        reasons,
    }
}

// ---------------------------------------------------------------------------
// Lexical matching
// ---------------------------------------------------------------------------

fn normalize_text(input: &str) -> String {
    let mut output = String::new();
    let mut pending_space = false;
    for ch in input.chars() {
        if ch == '_' || ch == '-' || ch.is_whitespace() {
            if !output.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            output.push(' ');
            pending_space = false;
        }
        for lower in ch.to_lowercase() {
            output.push(lower);
        }
    }
    output
}

fn is_query_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ',' | '，'
                | '.'
                | '。'
                | ';'
                | '；'
                | ':'
                | '：'
                | '/'
                | '\\'
                | '|'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '【'
                | '】'
                | '"'
                | '“'
                | '”'
                | '\''
                | '‘'
                | '’'
                | '!'
                | '！'
                | '?'
                | '？'
                | '<'
                | '>'
        )
}

fn parse_query_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if is_query_delimiter(ch) {
            if !current.trim().is_empty() {
                terms.push(current.trim().to_string());
            }
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        terms.push(current.trim().to_string());
    }
    let mut seen = HashSet::new();
    terms.retain(|term| seen.insert(term.to_lowercase()));
    terms
}

struct QueryUnit {
    needle: String,
    factor: i64,
}

fn build_query_units(
    query: Option<&str>,
    terms: &[String],
    groups: &[AliasGroup],
) -> Vec<QueryUnit> {
    let mut units: Vec<QueryUnit> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |needle: &str, factor: i64| {
        let normalized = normalize_text(needle);
        if normalized.is_empty() {
            return;
        }
        if seen.insert(normalized.clone()) {
            units.push(QueryUnit {
                needle: normalized,
                factor,
            });
        }
    };
    for term in terms {
        let normalized = normalize_text(term);
        if normalized.is_empty() {
            continue;
        }
        add(&normalized, 100);
        for group in groups {
            if group.matches_normalized(&normalized) {
                for form in group.all_forms() {
                    add(form, 90);
                }
            }
        }
    }
    if let Some(raw) = query {
        let phrase = normalize_text(raw);
        if !phrase.is_empty() && terms.len() > 1 {
            add(&phrase, 120);
        }
        if !phrase.is_empty() {
            for group in groups {
                if group.matches_normalized(&phrase) {
                    for form in group.all_forms() {
                        add(form, 80);
                    }
                }
            }
        }
    }
    units
}

fn evaluate_lexical(
    candidate: &Candidate,
    query: Option<&str>,
    terms: &[String],
    groups: &[AliasGroup],
) -> (i64, Vec<HitReason>) {
    let units = build_query_units(query, terms, groups);
    if units.is_empty() {
        return (0, Vec::new());
    }
    let tags_text = normalize_text(&format!(
        "{} {}",
        candidate.doc.tags.join(" "),
        candidate.doc.aliases.join(" ")
    ));
    let fields: [(&str, String, i64); 5] = [
        ("title", normalize_text(&candidate.doc.title), 10),
        ("tags", tags_text, 8),
        ("filename", normalize_text(&candidate.doc.filename), 6),
        ("summary", normalize_text(&candidate.doc.summary), 4),
        ("description", normalize_text(&candidate.doc.description), 2),
    ];
    let mut matched: Vec<Option<Vec<String>>> = vec![None; fields.len()];
    let mut score: i64 = 0;
    for unit in &units {
        for (index, (_, field_text, weight)) in fields.iter().enumerate() {
            if field_text.contains(&unit.needle) {
                let occurrences = field_text.matches(&unit.needle).count() as i64;
                score += weight * unit.factor;
                score += occurrences.min(4) * weight * 10;
                if occurrences > 0 {
                    let entry = matched[index].get_or_insert_with(Vec::new);
                    if !entry.contains(&unit.needle) && entry.len() < 3 {
                        entry.push(unit.needle.clone());
                    }
                }
            }
        }
    }
    if score <= 0 {
        return (0, Vec::new());
    }
    let mut reasons = Vec::new();
    for (index, (field_name, _, _)) in fields.iter().enumerate() {
        if let Some(needles) = &matched[index]
            && !needles.is_empty()
        {
            reasons.push(HitReason {
                kind: HitReasonKind::Lexical,
                field: (*field_name).to_string(),
                detail: format!("{} matches {}", field_name, needles.join(", ")),
            });
        }
    }
    (score, reasons)
}

// ---------------------------------------------------------------------------
// Request parsing
// ---------------------------------------------------------------------------

struct ParsedPreview {
    kind: PreviewKind,
    background: PreviewBackground,
    inline: bool,
    columns: Option<u32>,
}

struct ParsedSearch {
    query: Option<String>,
    terms: Vec<String>,
    filters: SearchFilters,
    limit: u32,
    cursor: Option<String>,
    preview: Option<ParsedPreview>,
}

fn parse_preview_request(raw: &Value) -> Result<ParsedPreview, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "preview must be an object",
            "preview",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "kind" | "background" | "inline" | "columns") {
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
    })
}

fn parse_search_params(values: &Value) -> Result<ParsedSearch, ApiError> {
    let Some(object) = values.as_object() else {
        return Err(
            params::invalid_params("params must be an object").with_detail("field", "params")
        );
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "query" | "filters" | "limit" | "cursor" | "preview"
        ) {
            return Err(params::unknown_field(key, "assets.search params"));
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
    let terms = query.as_deref().map(parse_query_terms).unwrap_or_default();
    // Validate DTO deserialization too so any future DTO drift is caught.
    let _: SearchParams =
        serde_json::from_value(values.clone()).map_err(params::map_serde_error)?;
    Ok(ParsedSearch {
        query,
        terms,
        filters,
        limit,
        cursor,
        preview,
    })
}

// ---------------------------------------------------------------------------
// Cursor
// ---------------------------------------------------------------------------

fn cursor_payload(
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
    offset: u64,
) -> Value {
    json!({
        "v": SEARCH_CURSOR_VERSION,
        "o": offset,
        "q": serde_json::to_value(query).unwrap_or(Value::Null),
        "f": serde_json::to_value(filters).unwrap_or(Value::Null),
        "l": limit,
    })
}

fn encode_cursor(library_id: &str, payload: &Value) -> String {
    let checksum = sha256_hex(format!(
        "shiori-search-cursor-v1\n{library_id}\n{}",
        store::canonical_json(payload)
    ));
    let envelope = json!({ "d": payload, "c": checksum });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_cursor(
    library_id: &str,
    cursor: &str,
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
) -> Result<u64, ApiError> {
    let invalid_cursor = || invalid("invalid cursor", "cursor", "invalid_cursor");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor.as_bytes())
        .map_err(|_| invalid_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    let Some(object) = value.as_object() else {
        return Err(invalid_cursor());
    };
    if object.len() != 2 {
        return Err(invalid_cursor());
    }
    let Some(payload) = object.get("d") else {
        return Err(invalid_cursor());
    };
    let Some(checksum) = object.get("c").and_then(Value::as_str) else {
        return Err(invalid_cursor());
    };
    let expected = sha256_hex(format!(
        "shiori-search-cursor-v1\n{library_id}\n{}",
        store::canonical_json(payload)
    ));
    if checksum != expected {
        return Err(invalid_cursor());
    }
    let Some(fields) = payload.as_object() else {
        return Err(invalid_cursor());
    };
    if fields.get("v").and_then(Value::as_u64) != Some(SEARCH_CURSOR_VERSION as u64) {
        return Err(invalid_cursor());
    }
    let query_expected = serde_json::to_value(query).unwrap_or(Value::Null);
    let filters_expected = serde_json::to_value(filters).unwrap_or(Value::Null);
    let query_matches = fields
        .get("q")
        .map(|value| store::canonical_json(value) == store::canonical_json(&query_expected))
        .unwrap_or(false);
    let filters_match = fields
        .get("f")
        .map(|value| store::canonical_json(value) == store::canonical_json(&filters_expected))
        .unwrap_or(false);
    let limit_matches = fields.get("l").and_then(Value::as_u64) == Some(limit as u64);
    if !query_matches || !filters_match || !limit_matches {
        return Err(invalid_cursor());
    }
    fields
        .get("o")
        .and_then(Value::as_u64)
        .ok_or_else(invalid_cursor)
}

// ---------------------------------------------------------------------------
// Cards and previews
// ---------------------------------------------------------------------------

struct ScoredCandidate {
    candidate_index: usize,
    score: i64,
    matched_sequence: Option<String>,
    reasons: Vec<HitReason>,
}

fn facts_for(candidate: &Candidate, matched_sequence: Option<&str>) -> SearchFacts {
    let facts = &candidate.version.technical_facts;
    let summary = &candidate.version.summary;
    let sequence = matched_sequence.and_then(|name| {
        candidate
            .version
            .sequences
            .iter()
            .find(|sequence| sequence.name == name)
    });
    let (playback_frame_count, fps, frame_durations_ms, total_duration_ms, loop_play) =
        match sequence {
            Some(sequence) => {
                let total = if let Some(fps) = sequence.fps {
                    (fps > 0.0).then(|| sequence.frames.len() as f64 * 1000.0 / fps)
                } else {
                    sequence
                        .frame_durations_ms
                        .as_ref()
                        .map(|durations| durations.iter().map(|d| *d as u64).sum::<u64>() as f64)
                };
                (
                    Some(sequence.frames.len() as u32),
                    sequence.fps,
                    sequence.frame_durations_ms.clone(),
                    total,
                    Some(sequence.loop_play),
                )
            }
            None => (
                summary.playback_frame_count,
                summary.fps,
                summary.frame_durations_ms.clone(),
                summary.total_duration_ms,
                summary.loop_play,
            ),
        };
    SearchFacts {
        source_width: facts.source_width,
        source_height: facts.source_height,
        cell_width: summary.cell_width,
        cell_height: summary.cell_height,
        frame_structure_mode: summary.mode,
        slot_count: summary.slot_count,
        empty_slot_count: summary.empty_slot_count,
        playback_frame_count,
        fps,
        frame_durations_ms,
        total_duration_ms,
        loop_play,
        has_alpha_channel: facts.has_alpha_channel,
        transparent_pixel_count: facts.transparent_pixel_count,
        is_fully_opaque: facts.is_fully_opaque,
    }
}

struct PendingPreviewIndex {
    manifest: PreviewManifest,
    content_sha256: String,
}

struct CardWork {
    candidate_index: usize,
    card: SearchCard,
}

fn push_unique(reasons: &mut Vec<String>, reason: &str) {
    if !reasons.iter().any(|existing| existing == reason) {
        reasons.push(reason.to_string());
    }
}

fn upsert_preview_index(
    conn: &Connection,
    manifest: &PreviewManifest,
    content_sha256: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let relative_path = preview::preview_relative_path(&manifest.preview_id);
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|error| db::internal_error("preview manifest encode", error))?;
    db::map_db(
        "search preview index upsert",
        conn.execute(
            "INSERT INTO derived_outputs(
                cache_key, output_kind, asset_id, version_id, processor_id,
                processor_version, relative_path, content_sha256, generated_at,
                manifest_json
             ) VALUES (?1, 'preview', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                output_kind = 'preview',
                asset_id = excluded.asset_id,
                version_id = excluded.version_id,
                processor_id = excluded.processor_id,
                processor_version = excluded.processor_version,
                relative_path = excluded.relative_path,
                content_sha256 = CASE
                    WHEN excluded.content_sha256 != '' THEN excluded.content_sha256
                    ELSE derived_outputs.content_sha256
                END,
                generated_at = excluded.generated_at,
                manifest_json = excluded.manifest_json",
            params![
                manifest.preview_id,
                manifest.asset_id,
                manifest.version_id,
                manifest.processor.id,
                manifest.processor.version,
                relative_path,
                content_sha256,
                now_text,
                manifest_json,
            ],
        ),
    )?;
    Ok(())
}

struct PreviewApplyResult {
    inline_requested: bool,
    inline_omitted: bool,
}

fn apply_search_previews(
    state: &CoreState,
    request: &ParsedPreview,
    cards: &mut [CardWork],
    candidates: &[Candidate],
    derived_paused: bool,
    truncation_reasons: &mut Vec<String>,
) -> Result<PreviewApplyResult, ApiError> {
    let mut pending: Vec<PendingPreviewIndex> = Vec::new();
    let mut inline_omitted = false;
    let mut inline_base64_total: usize = 0;
    let root = state.library.root();

    for work in cards.iter_mut() {
        let candidate = &candidates[work.candidate_index];
        if request.kind == PreviewKind::Filmstrip && candidate.version.sequences.is_empty() {
            if request.inline {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_unavailable");
            }
            continue;
        }
        let selection = match preview::select_frames(
            &candidate.version.frame_map,
            &candidate.version.sequences,
            candidate.version.default_sequence.as_deref(),
            request.kind,
            work.card.matched_sequence.as_deref(),
            None,
            request.columns,
        ) {
            Ok(selection) => selection,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        if selection.frames.is_empty() {
            if request.inline {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_unavailable");
            }
            continue;
        }
        let processor = match processor::selected_processor(request.kind) {
            Ok(processor) => processor,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let file_infos = match preview::version_preview_file_infos(&candidate.version) {
            Ok(infos) => infos,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let identity_input = PreviewIdentityInput {
            asset_id: &candidate.asset_id,
            version_id: &candidate.version.version_id,
            kind: request.kind,
            background: request.background,
            sequence: selection.sequence.as_ref(),
            frames: &selection.frames,
            columns: selection.columns,
            processor: &processor,
            draft: None,
            files: &file_infos,
        };
        let identity = match preview::preview_identity(&identity_input) {
            Ok(identity) => identity,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        work.card.preview_ref = Some(PreviewRef {
            preview_id: identity.preview_id.clone(),
            kind: request.kind,
            background: request.background,
            asset_id: candidate.asset_id.clone(),
            version_id: candidate.version.version_id.clone(),
        });
        if derived_paused {
            if request.inline {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_not_ready");
            }
            continue;
        }
        let files = match preview::load_version_preview_files(root, &candidate.version) {
            Ok(files) => files,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let input = PreviewInput {
            asset_id: candidate.asset_id.clone(),
            version_id: candidate.version.version_id.clone(),
            kind: request.kind,
            background: request.background,
            sequence: selection.sequence,
            manifest_sequence: selection.manifest_sequence,
            frames: selection.frames,
            columns: selection.columns,
            processor: processor.clone(),
            draft: None,
            files: &files,
        };
        let plan = match preview::plan_preview(&input) {
            Ok(plan) => plan,
            Err(_) => {
                if request.inline {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                }
                continue;
            }
        };
        let manifest = plan.manifest.clone();
        work.card.preview_ref = Some(PreviewRef {
            preview_id: manifest.preview_id.clone(),
            kind: manifest.kind,
            background: manifest.background,
            asset_id: manifest.asset_id.clone(),
            version_id: manifest.version_id.clone(),
        });
        if request.inline {
            let bytes = match preview::render_plan_png(&plan, &files) {
                Ok(bytes) => bytes,
                Err(_) => {
                    inline_omitted = true;
                    push_unique(truncation_reasons, "inline_preview_unavailable");
                    pending.push(PendingPreviewIndex {
                        manifest,
                        content_sha256: String::new(),
                    });
                    continue;
                }
            };
            let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            if inline_base64_total.saturating_add(data_base64.len())
                > MAX_INLINE_PREVIEW_BASE64_BYTES
            {
                inline_omitted = true;
                push_unique(truncation_reasons, "preview_budget_exceeded");
                pending.push(PendingPreviewIndex {
                    manifest,
                    content_sha256: String::new(),
                });
                continue;
            }
            if preview::write_preview_cache(root, &manifest.preview_id, &bytes).is_err() {
                inline_omitted = true;
                push_unique(truncation_reasons, "inline_preview_unavailable");
                pending.push(PendingPreviewIndex {
                    manifest,
                    content_sha256: String::new(),
                });
                continue;
            }
            inline_base64_total = inline_base64_total.saturating_add(data_base64.len());
            let image_sha256 = sha256_hex(&bytes);
            let inline = InlinePreview {
                preview: manifest.clone(),
                mime: "image/png".to_string(),
                byte_length: bytes.len() as u64,
                image_sha256: image_sha256.clone(),
                data_base64,
            };
            work.card.inline_preview = Some(inline);
            pending.push(PendingPreviewIndex {
                manifest,
                content_sha256: image_sha256,
            });
        } else {
            pending.push(PendingPreviewIndex {
                manifest,
                content_sha256: String::new(),
            });
        }
    }

    if !pending.is_empty() {
        let now_text = now_rfc3339();
        let conn = state.db.lock();
        for entry in &pending {
            upsert_preview_index(&conn, &entry.manifest, &entry.content_sha256, &now_text)?;
        }
    }
    Ok(PreviewApplyResult {
        inline_requested: request.inline,
        inline_omitted,
    })
}

// ---------------------------------------------------------------------------
// assets.search
// ---------------------------------------------------------------------------

pub fn search(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match search_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn search_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    let parsed = parse_search_params(values)?;
    let snapshot = {
        let conn = state.db.lock();
        load_snapshot(&conn)?
    };
    let scoped_candidates = snapshot.candidates;
    let aliases = snapshot.aliases;
    let derived_paused = snapshot.derived_paused;
    let total_active = snapshot.total_active;
    let lexical_indexed = snapshot.lexical_indexed;
    let index_generation = snapshot.index_generation;

    let mut scored: Vec<ScoredCandidate> = Vec::new();
    let has_terms = !parsed.terms.is_empty();
    for (index, candidate) in scoped_candidates.iter().enumerate() {
        let filter_outcome = evaluate_filters(candidate, &parsed.filters);
        if !filter_outcome.matched {
            continue;
        }
        let (score, lexical_reasons) = if has_terms {
            evaluate_lexical(candidate, parsed.query.as_deref(), &parsed.terms, &aliases)
        } else {
            (0, Vec::new())
        };
        if has_terms && score <= 0 {
            continue;
        }
        let mut reasons = lexical_reasons;
        reasons.extend(filter_outcome.reasons);
        scored.push(ScoredCandidate {
            candidate_index: index,
            score,
            matched_sequence: filter_outcome.matched_sequence,
            reasons,
        });
    }

    if has_terms {
        scored.sort_by(|left, right| {
            right.score.cmp(&left.score).then_with(|| {
                scoped_candidates[left.candidate_index]
                    .asset_id
                    .cmp(&scoped_candidates[right.candidate_index].asset_id)
            })
        });
    } else {
        scored.sort_by(|left, right| {
            scoped_candidates[left.candidate_index]
                .asset_id
                .cmp(&scoped_candidates[right.candidate_index].asset_id)
        });
    }

    let total_matches = scored.len();
    let offset = match &parsed.cursor {
        None => 0u64,
        Some(cursor) => decode_cursor(
            state.library_id(),
            cursor,
            &parsed.query,
            &parsed.filters,
            parsed.limit,
        )?,
    };
    if offset > total_matches as u64 || (offset == total_matches as u64 && offset > 0) {
        return Err(invalid("invalid cursor", "cursor", "invalid_cursor"));
    }
    let start = offset as usize;
    let end = (start + parsed.limit as usize).min(total_matches);
    let has_more = end < total_matches;
    let next_cursor = if has_more {
        let payload = cursor_payload(&parsed.query, &parsed.filters, parsed.limit, end as u64);
        Some(encode_cursor(state.library_id(), &payload))
    } else {
        None
    };

    let mut cards: Vec<CardWork> = Vec::with_capacity(end - start);
    for scored_candidate in &scored[start..end] {
        let candidate = &scoped_candidates[scored_candidate.candidate_index];
        let facts = facts_for(candidate, scored_candidate.matched_sequence.as_deref());
        let card = SearchCard {
            asset_id: candidate.asset_id.clone(),
            version_id: candidate.version.version_id.clone(),
            asset_class: candidate.asset_class,
            title: candidate.metadata.title.clone(),
            summary: candidate.metadata.summary.clone(),
            tags: candidate.metadata.tags.clone(),
            facts,
            matched_sequence: scored_candidate.matched_sequence.clone(),
            matched_frame_key: None,
            reasons: scored_candidate.reasons.clone(),
            processing: ProcessingStatus {
                previews: ProcessingState::Missing,
                search_index: ProcessingState::Missing,
                derived_paused,
            },
            preview_ref: None,
            inline_preview: None,
        };
        cards.push(CardWork {
            candidate_index: scored_candidate.candidate_index,
            card,
        });
    }

    let mut truncation_reasons: Vec<String> = Vec::new();
    if has_more {
        push_unique(&mut truncation_reasons, "page_limit");
    }
    let mut inline_omitted = false;
    if let Some(preview_request) = &parsed.preview
        && !cards.is_empty()
    {
        let apply = apply_search_previews(
            state,
            preview_request,
            &mut cards,
            &scoped_candidates,
            derived_paused,
            &mut truncation_reasons,
        )?;
        inline_omitted = apply.inline_requested && apply.inline_omitted;
    }
    if let Some(preview_request) = &parsed.preview
        && cards.is_empty()
        && preview_request.inline
    {
        inline_omitted = false;
    }

    let mut final_generation = index_generation;
    {
        let conn = state.db.lock();
        let paused_now = derived::derived_paused_conn(&conn)?;
        final_generation = store::get_setting(&conn, "index_generation")?
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(final_generation);
        for work in &mut cards {
            let candidate = &scoped_candidates[work.candidate_index];
            let previews = derived::preview_processing_state(&conn, &candidate.version.version_id)?;
            work.card.processing = ProcessingStatus {
                previews,
                search_index: candidate.search_index_state,
                derived_paused: paused_now,
            };
        }
    }

    let interpretation = SearchInterpretation {
        raw_query: parsed.query.clone(),
        terms: parsed.terms.clone(),
        explicit_filters: parsed.filters.clone(),
        effective_filters: parsed.filters.clone(),
    };

    let mut modes_used = Vec::new();
    if has_terms {
        modes_used.push(RetrievalMode::Lexical);
    }
    let mut notes = vec!["semantic vectors are not configured".to_string()];
    if total_active == 0 {
        notes.push("no active assets in scope".to_string());
    } else if lexical_indexed < total_active {
        if derived_paused {
            notes.push(
                "derived processing is paused; lexical index may lag the authoritative catalog"
                    .to_string(),
            );
        } else {
            notes.push(
                "lexical index is behind the authoritative catalog; authoritative fallback used"
                    .to_string(),
            );
        }
    }
    let retrieval = RetrievalInfo {
        modes_used,
        coverage: RetrievalCoverage {
            total_active,
            lexical_indexed,
            text_vector_indexed: 0,
            visual_vector_indexed: 0,
        },
        notes,
    };

    let items_empty = cards.is_empty();
    let top_score = scored.get(start).map(|item| item.score).unwrap_or(0);
    let suggestions = build_suggestions(has_terms, items_empty, top_score, &parsed.filters);

    let truncated = has_more || inline_omitted;
    let result = SearchResult {
        interpretation,
        items: cards.into_iter().map(|work| work.card).collect(),
        index_generation: final_generation,
        retrieval,
        has_more,
        next_cursor,
        truncated,
        truncation_reasons,
        suggestions,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

fn build_suggestions(
    has_terms: bool,
    items_empty: bool,
    top_score: i64,
    filters: &SearchFilters,
) -> Vec<String> {
    let mut suggestions = Vec::new();
    if items_empty {
        if has_terms {
            suggestions.push("Try fewer or more general query terms.".to_string());
        }
        if has_sequence_filters(filters) {
            suggestions.push("Relax playback_frame_count, fps or loop filters.".to_string());
        }
        if filters.missing_fields.is_some() {
            suggestions.push("Remove or shorten the missing_fields filter.".to_string());
        }
        if filters.tags.is_some() {
            suggestions.push("Remove or reduce required tags.".to_string());
        }
        if filters_present(filters) && suggestions.is_empty() {
            suggestions.push("Relax or remove structured filters.".to_string());
        }
        if suggestions.is_empty() {
            suggestions.push("Add descriptive keywords or tags.".to_string());
        }
    } else if has_terms && top_score < LOW_CONFIDENCE_SCORE {
        suggestions
            .push("Add terms from an asset title or tags to improve match confidence.".to_string());
    }
    suggestions
}

// ---------------------------------------------------------------------------
// facets.list
// ---------------------------------------------------------------------------

pub fn facets(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match facets_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

struct ParsedFacets {
    filters: SearchFilters,
    fields: Vec<String>,
}

fn parse_facets_params(values: &Value) -> Result<ParsedFacets, ApiError> {
    let Some(object) = values.as_object() else {
        return Err(
            params::invalid_params("params must be an object").with_detail("field", "params")
        );
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "filters" | "fields") {
            return Err(params::unknown_field(key, "facets.list params"));
        }
    }
    let filters = match object.get("filters") {
        None => SearchFilters::default(),
        Some(value) => parse_filters(value)?,
    };
    let fields = match object.get("fields") {
        None => FACET_FIELD_NAMES
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        Some(value) => {
            let Some(items) = value.as_array() else {
                return Err(invalid(
                    "fields must be an array of strings",
                    "fields",
                    "invalid_type",
                ));
            };
            let mut fields = Vec::with_capacity(items.len());
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err(invalid(
                        "fields must be an array of strings",
                        "fields",
                        "invalid_type",
                    ));
                };
                if !FACET_FIELD_NAMES.contains(&name) {
                    return Err(
                        ApiError::new(ErrorCode::InvalidRequest, "unknown facet field")
                            .with_detail("field", name.to_string())
                            .with_detail("reason", "unknown_field"),
                    );
                }
                if !fields.iter().any(|existing| existing == name) {
                    fields.push(name.to_string());
                }
            }
            fields
        }
    };
    Ok(ParsedFacets { filters, fields })
}

fn facet_value_type(name: &str) -> FacetValueType {
    match name {
        "asset_class" | "mime" | "frame_structure_mode" => FacetValueType::Enum,
        "transparent" | "has_alpha_channel" | "loop" => FacetValueType::Boolean,
        "slot_count" | "playback_frame_count" => FacetValueType::Integer,
        "fps" => FacetValueType::Number,
        _ => FacetValueType::String,
    }
}

fn format_f64_canonical(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn facet_aliases(value: &str, group: &str, groups: &[AliasGroup]) -> Vec<String> {
    if group != "tags" {
        return Vec::new();
    }
    let normalized = normalize_text(value);
    let value_key = value.trim().to_lowercase();
    let mut aliases = Vec::new();
    let mut seen = HashSet::new();
    for alias_group in groups {
        if !alias_group.matches_normalized(&normalized) {
            continue;
        }
        let canonical_key = alias_group.canonical.trim().to_lowercase();
        if canonical_key != value_key && seen.insert(canonical_key) {
            aliases.push(alias_group.canonical.clone());
        }
        for alias in &alias_group.aliases {
            let alias_key = alias.trim().to_lowercase();
            if alias_key != value_key && seen.insert(alias_key) {
                aliases.push(alias.clone());
            }
        }
    }
    aliases
}

fn facets_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    let parsed = parse_facets_params(values)?;
    let snapshot = {
        let conn = state.db.lock();
        load_snapshot(&conn)?
    };
    let groups = snapshot.aliases;
    let filtered: Vec<(&Candidate, FilterOutcome)> = snapshot
        .candidates
        .iter()
        .filter_map(|candidate| {
            let outcome = evaluate_filters(candidate, &parsed.filters);
            outcome.matched.then_some((candidate, outcome))
        })
        .collect();

    let mut result_fields = Vec::with_capacity(parsed.fields.len());
    for name in &parsed.fields {
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut unknown_count = 0u64;
        for (candidate, outcome) in &filtered {
            let candidate = *candidate;
            let summary = &candidate.version.summary;
            let facts = &candidate.version.technical_facts;
            match name.as_str() {
                "asset_class" => {
                    *counts
                        .entry(assets::asset_class_as_str(candidate.asset_class).to_string())
                        .or_insert(0) += 1;
                }
                "mime" => {
                    *counts.entry(facts.mime.clone()).or_insert(0) += 1;
                }
                "frame_structure_mode" => {
                    let mode = match summary.mode {
                        FrameStructureMode::Single => "single",
                        FrameStructureMode::Grid => "grid",
                        FrameStructureMode::Explicit => "explicit",
                        FrameStructureMode::Files => "files",
                    };
                    *counts.entry(mode.to_string()).or_insert(0) += 1;
                }
                "transparent" => {
                    let value = facts.transparent_pixel_count > 0;
                    *counts.entry(value.to_string()).or_insert(0) += 1;
                }
                "has_alpha_channel" => {
                    *counts
                        .entry(facts.has_alpha_channel.to_string())
                        .or_insert(0) += 1;
                }
                "slot_count" => {
                    *counts.entry(summary.slot_count.to_string()).or_insert(0) += 1;
                }
                "playback_frame_count" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.playback_frame_count {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "fps" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.fps {
                        Some(value) => {
                            *counts.entry(format_f64_canonical(value)).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "loop" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.loop_play {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "tags" => {
                    let asset_tags: BTreeSet<&str> = candidate
                        .metadata
                        .tags
                        .iter()
                        .map(|tag| tag.trim())
                        .filter(|tag| !tag.is_empty())
                        .collect();
                    for tag in asset_tags {
                        *counts.entry(tag.to_string()).or_insert(0) += 1;
                    }
                }
                _ => {}
            }
        }
        let mut values: Vec<(String, u64)> =
            counts.into_iter().filter(|(_, count)| *count > 0).collect();
        values.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let facet_values = values
            .into_iter()
            .map(|(value, count)| FacetValue {
                aliases: facet_aliases(&value, name, &groups),
                value,
                count,
            })
            .collect();
        result_fields.push(FacetField {
            name: name.clone(),
            value_type: facet_value_type(name),
            values: facet_values,
            unknown_count,
        });
    }
    let result = FacetsListResult {
        fields: result_fields,
        index_generation: snapshot.index_generation,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// Derived search_documents maintenance (outbox consumer / rebuild)
// ---------------------------------------------------------------------------

fn delete_search_document(conn: &Connection, asset_id: &str) -> Result<(), ApiError> {
    db::map_db(
        "search document delete",
        conn.execute(
            "DELETE FROM search_documents WHERE asset_id = ?1",
            params![asset_id],
        ),
    )?;
    Ok(())
}

fn upsert_search_document_from_authority(
    conn: &Connection,
    asset_id: &str,
    groups: &[AliasGroup],
    now_text: &str,
) -> Result<(), ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return delete_search_document(conn, asset_id);
    };
    if asset.lifecycle != LifecycleState::Active {
        return delete_search_document(conn, asset_id);
    }
    let Some(version_id) = asset.current_version_id.clone() else {
        return delete_search_document(conn, asset_id);
    };
    let Some(version) = assets::load_version(conn, &version_id)? else {
        return delete_search_document(conn, asset_id);
    };
    let filename = primary_filename(&version);
    let doc = build_lexical_doc(filename, &asset.metadata, groups);
    let tags_json = serde_json::to_string(&doc.tags)
        .map_err(|error| db::internal_error("search tags encode", error))?;
    let aliases_json = serde_json::to_string(&doc.aliases)
        .map_err(|error| db::internal_error("search aliases encode", error))?;
    db::map_db(
        "search document upsert",
        conn.execute(
            "INSERT INTO search_documents(
                asset_id, version_id, metadata_revision, filename, title, summary,
                description, tags_json, aliases_json, indexed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(asset_id) DO UPDATE SET
                version_id = excluded.version_id,
                metadata_revision = excluded.metadata_revision,
                filename = excluded.filename,
                title = excluded.title,
                summary = excluded.summary,
                description = excluded.description,
                tags_json = excluded.tags_json,
                aliases_json = excluded.aliases_json,
                indexed_at = excluded.indexed_at",
            params![
                asset_id,
                version.version_id,
                asset.metadata_revision as i64,
                doc.filename,
                doc.title,
                doc.summary,
                doc.description,
                tags_json,
                aliases_json,
                now_text,
            ],
        ),
    )?;
    Ok(())
}

/// Refreshes the derived lexical document for one asset inside a short
/// transaction (called by the outbox consumer after authoritative changes).
pub fn refresh_search_document_tx(
    conn: &Connection,
    asset_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let groups = load_alias_groups(conn)?;
    upsert_search_document_from_authority(conn, asset_id, &groups, now_text)
}

fn search_index_needs_rebuild(conn: &Connection) -> Result<bool, ApiError> {
    let active: i64 = db::map_db(
        "search index active count",
        conn.query_row(
            "SELECT COUNT(*) FROM assets
             WHERE lifecycle = 'active' AND current_version_id IS NOT NULL",
            [],
            |row| row.get(0),
        ),
    )?;
    let documents: i64 = db::map_db(
        "search index document count",
        conn.query_row("SELECT COUNT(*) FROM search_documents", [], |row| {
            row.get(0)
        }),
    )?;
    let fresh: i64 = db::map_db(
        "search index fresh count",
        conn.query_row(
            "SELECT COUNT(*) FROM assets a
             JOIN search_documents d ON d.asset_id = a.asset_id
             WHERE a.lifecycle = 'active'
               AND a.current_version_id IS NOT NULL
               AND d.version_id = a.current_version_id
               AND d.metadata_revision = a.metadata_revision",
            [],
            |row| row.get(0),
        ),
    )?;
    Ok(active != fresh || documents != fresh)
}

/// Rebuilds the derived lexical index from authoritative rows if it is
/// missing, stale, or has rows for non-active assets. A no-op while derived
/// processing is paused.
pub fn reconcile_search_index(state: &CoreState) -> Result<bool, ApiError> {
    let mut conn = state.db.lock();
    if derived::derived_paused_conn(&conn)? {
        return Ok(false);
    }
    if !search_index_needs_rebuild(&conn)? {
        return Ok(false);
    }
    let groups = load_alias_groups(&conn)?;
    let now_text = now_rfc3339();
    let tx = db::map_db("search index rebuild begin", conn.transaction())?;
    db::map_db(
        "search index clear",
        tx.execute("DELETE FROM search_documents", []),
    )?;
    let asset_ids: Vec<String> = {
        let mut statement = db::map_db(
            "search index rebuild ids prepare",
            tx.prepare(
                "SELECT asset_id FROM assets
                 WHERE lifecycle = 'active' AND current_version_id IS NOT NULL
                 ORDER BY asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("search index rebuild ids", rows)?
    };
    for asset_id in asset_ids {
        upsert_search_document_from_authority(&tx, &asset_id, &groups, &now_text)?;
    }
    store::bump_index_generation(&tx)?;
    db::map_db("search index rebuild commit", tx.commit())?;
    Ok(true)
}

/// Convenience helper for tests/other modules: current generation value.
#[allow(dead_code)]
pub fn current_index_generation(conn: &Connection) -> Result<u64, ApiError> {
    Ok(store::get_setting(conn, "index_generation")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0))
}
