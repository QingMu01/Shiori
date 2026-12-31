//! JSON-schema fragments shared by several tool input schemas.

use serde_json::{Map, Value, json};

fn described(mut schema: Value, description: &str) -> Value {
    if let Some(object) = schema.as_object_mut() {
        object.insert("description".to_string(), json!(description));
    }
    schema
}

fn object(entries: Vec<(&str, Value)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn properties(entries: Vec<(&str, Value)>) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

pub(super) fn search_filters_schema() -> Value {
    let properties = properties(vec![
        (
            "asset_class",
            described(
                json!({ "type": "string", "enum": ["static_image", "frame_sequence", "document", "timed_media", "model", "bundle", "opaque"] }),
                "Filter by registered asset class.",
            ),
        ),
        (
            "mime",
            described(
                json!({ "type": "string" }),
                "Exact MIME type of the current version's primary file.",
            ),
        ),
        (
            "format_id",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Exact content profile format id (e.g. png_frame, gltf_json); versions without a content profile never match.",
            ),
        ),
        (
            "format_subtype",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Exact content profile format subtype; versions without a content profile never match.",
            ),
        ),
        (
            "model_family",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Model family: 3d, spine or live2d.",
            ),
        ),
        (
            "model_action",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "3D animation, Spine animation or Live2D motion/action group name.",
            ),
        ),
        (
            "model_skin",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Spine skin or glTF skin name.",
            ),
        ),
        (
            "model_expression",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Live2D expression name.",
            ),
        ),
        (
            "model_material",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Model material name.",
            ),
        ),
        (
            "model_motion_group",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Live2D motion group name.",
            ),
        ),
        (
            "width",
            described(
                json!({ "type": "integer", "minimum": 1 }),
                "Exact source width in pixels (frame assets only).",
            ),
        ),
        (
            "height",
            described(
                json!({ "type": "integer", "minimum": 1 }),
                "Exact source height in pixels (frame assets only).",
            ),
        ),
        (
            "cell_size",
            object(vec![
                ("type", json!("object")),
                ("additionalProperties", json!(false)),
                (
                    "description",
                    json!(
                        "Exact grid cell width and height (frame assets only); both fields are required."
                    ),
                ),
                (
                    "properties",
                    Value::Object(properties(vec![
                        (
                            "width",
                            described(
                                json!({ "type": "integer", "minimum": 1 }),
                                "Cell width in pixels.",
                            ),
                        ),
                        (
                            "height",
                            described(
                                json!({ "type": "integer", "minimum": 1 }),
                                "Cell height in pixels.",
                            ),
                        ),
                    ])),
                ),
                ("required", json!(["width", "height"])),
            ]),
        ),
        (
            "transparent",
            described(
                json!({ "type": "boolean" }),
                "Frame assets only: true requires at least one fully transparent pixel, false requires none.",
            ),
        ),
        (
            "has_alpha_channel",
            described(
                json!({ "type": "boolean" }),
                "Frame assets only: whether the source image has an alpha channel.",
            ),
        ),
        (
            "frame_structure_mode",
            described(
                json!({ "type": "string", "enum": ["single", "grid", "explicit", "files", "none"] }),
                "Frame structure mode: single, grid, explicit, files or none (non-frame assets).",
            ),
        ),
        (
            "slot_count",
            described(
                json!({ "type": "integer", "minimum": 1 }),
                "Frame assets only: exact FrameMap slot count including empty slots.",
            ),
        ),
        (
            "playback_frame_count",
            described(
                json!({ "type": "integer", "minimum": 1 }),
                "Exact playable frame count in the matched sequence.",
            ),
        ),
        (
            "fps",
            described(
                json!({ "type": "number", "exclusiveMinimum": 0 }),
                "Exact playback frames per second of the matched sequence.",
            ),
        ),
        (
            "loop",
            described(json!({ "type": "boolean" }), "Sequence loop flag."),
        ),
        (
            "missing_fields",
            described(
                json!({
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": [
                            "title", "summary", "description", "category", "series",
                            "applicable_scenes", "avoid_scenes", "notes", "tags",
                            "relations", "collections"
                        ]
                    }
                }),
                "Require all listed metadata fields to be absent/unknown; with no query and this filter, results page by asset_id keyset in ascending order.",
            ),
        ),
        (
            "tags",
            described(
                json!({ "type": "array", "items": { "type": "string" } }),
                "Require assets carrying all listed tags; aliases are normalized to canonical terms by Core.",
            ),
        ),
        (
            "collection_ids",
            described(
                json!({
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 50,
                    "items": { "type": "string" }
                }),
                "Require membership in all listed collection IDs.",
            ),
        ),
        (
            "series",
            described(json!({ "type": "string" }), "Exact series name."),
        ),
        (
            "category",
            described(
                json!({ "type": "string" }),
                "Exact match on trimmed authoritative metadata.category; missing/blank categories never match.",
            ),
        ),
        (
            "rights_status",
            described(
                json!({ "type": "string", "enum": ["valid", "expired", "unknown"] }),
                "Derived rights status; use rights_missing_fields to require unknown rights facts.",
            ),
        ),
        (
            "rights_review_status",
            described(
                json!({ "type": "string", "enum": ["unknown", "unreviewed", "accepted", "rejected"] }),
                "Rights review status.",
            ),
        ),
        (
            "rights_license_scope",
            described(
                json!({ "type": "string" }),
                "Exact rights license_scope value.",
            ),
        ),
        (
            "rights_responsible_party",
            described(
                json!({ "type": "string" }),
                "Exact rights responsible_party value.",
            ),
        ),
        (
            "rights_missing_fields",
            described(
                json!({
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": [
                            "source_credential", "license_scope", "valid_from", "valid_until",
                            "responsible_party", "review_status", "note"
                        ]
                    }
                }),
                "Require all listed rights fields to be unknown/unset.",
            ),
        ),
    ]);
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!(
                "Structured hard filters applied before Top-K. Unknown facts never satisfy explicit filters; restricted subjects only see readable fields and scope."
            ),
        ),
        ("properties", Value::Object(properties)),
    ])
}

pub(super) fn rights_fields_schema() -> Value {
    object(vec![
        ("type", json!("array")),
        (
            "description",
            json!(
                "Rights field names to request; omit to read all readable fields. Requesting an unreadable field returns out_of_scope."
            ),
        ),
        (
            "items",
            json!({
                "type": "string",
                "enum": [
                    "source_credential", "license_scope", "valid_from", "valid_until",
                    "responsible_party", "review_status", "note"
                ]
            }),
        ),
    ])
}

pub(super) fn placement_schema() -> Value {
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!("Library placement path; Core normalizes the path and checks conflicts."),
        ),
        (
            "properties",
            Value::Object(properties(vec![(
                "path",
                described(
                    json!({ "type": "string" }),
                    "Logical placement path inside the library, e.g. characters/hero/idle.",
                ),
            )])),
        ),
        ("required", json!(["path"])),
    ])
}

pub(super) fn candidate_ref_schema() -> Value {
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!("Ordered candidate reference captured at the current version/metadata revision."),
        ),
        (
            "properties",
            Value::Object(properties(vec![
                (
                    "asset_id",
                    described(json!({ "type": "string" }), "Asset UUID."),
                ),
                (
                    "version_id",
                    described(
                        json!({ "type": "string" }),
                        "Optional captured version UUID; defaults to the current version.",
                    ),
                ),
                (
                    "sequence_name",
                    described(json!({ "type": "string" }), "Optional frame-sequence name."),
                ),
                (
                    "frame_key",
                    described(
                        json!({ "type": "string" }),
                        "Optional frame key within sequence_name.",
                    ),
                ),
            ])),
        ),
        ("required", json!(["asset_id"])),
    ])
}

pub(super) fn search_preview_schema() -> Value {
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!(
                "Optional numbered preview for matching cards. Previews are rendered per card (one image per card, not a combined cross-card sheet). Set inline=true to embed one PNG image block per card within the inline budget; cards over budget or not ready keep preview_ref/resource_link and are counted in inline_preview_omitted. Without inline, only a preview_ref is returned."
            ),
        ),
        (
            "properties",
            Value::Object(properties(vec![
                (
                    "kind",
                    described(
                        json!({ "type": "string", "enum": ["contact_sheet", "filmstrip"] }),
                        "Per-card preview layout: contact_sheet (grid) or filmstrip (horizontal frame strip).",
                    ),
                ),
                (
                    "background",
                    described(
                        json!({ "type": "string", "enum": ["checkerboard", "light", "dark"] }),
                        "Preview backdrop.",
                    ),
                ),
                (
                    "inline",
                    described(
                        json!({ "type": "boolean" }),
                        "Set inline=true to embed one preview PNG image block per card within the inline budget; cards over budget or not ready omit inline content (preview_ref/resource_link remain) and are counted in inline_preview_omitted, while embedded cards are counted in inline_preview_returned. false/omitted returns only preview_ref.",
                    ),
                ),
                (
                    "columns",
                    described(
                        json!({ "type": "integer", "minimum": 1, "maximum": 16 }),
                        "Grid columns for contact_sheet (1-16).",
                    ),
                ),
                (
                    "max_size",
                    described(
                        json!({ "type": "integer", "minimum": 16, "maximum": 2048 }),
                        "Optional longest-side cap for returned preview PNG bytes (16-2048); only shrinks inline/read image bytes and sets preview_ref.max_size without changing manifests or preview_id.",
                    ),
                ),
            ])),
        ),
        ("required", json!(["kind"])),
    ])
}

pub(super) fn model_preview_selector_schema() -> Value {
    let properties = properties(vec![
        (
            "views",
            described(
                json!({
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 16,
                    "items": { "type": "string", "enum": ["front", "right", "back", "top"] }
                }),
                "3D views to render (1-16); mutually exclusive with view.",
            ),
        ),
        (
            "view",
            described(
                json!({ "type": "string", "enum": ["front", "right", "back", "top"] }),
                "Single 3D view alias; mutually exclusive with views.",
            ),
        ),
        (
            "skin",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Spine skin name.",
            ),
        ),
        (
            "animation",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Animation or motion name.",
            ),
        ),
        (
            "expression",
            described(
                json!({ "type": "string", "minLength": 1 }),
                "Live2D expression name.",
            ),
        ),
        (
            "sample_ms",
            described(
                json!({ "type": "integer", "minimum": 0 }),
                "Sample time in milliseconds; mutually exclusive with time_ms.",
            ),
        ),
        (
            "time_ms",
            described(
                json!({ "type": "integer", "minimum": 0 }),
                "Alias of sample_ms; mutually exclusive with sample_ms.",
            ),
        ),
        (
            "background",
            described(
                json!({ "type": "string", "enum": ["checkerboard", "light", "dark"] }),
                "Preview backdrop.",
            ),
        ),
        (
            "width",
            described(
                json!({ "type": "integer", "minimum": 16, "maximum": 512 }),
                "Render width in pixels (16-512).",
            ),
        ),
        (
            "height",
            described(
                json!({ "type": "integer", "minimum": 16, "maximum": 512 }),
                "Render height in pixels (16-512).",
            ),
        ),
        (
            "columns",
            described(
                json!({ "type": "integer", "minimum": 1, "maximum": 16 }),
                "Collage columns (1-16).",
            ),
        ),
    ]);
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!(
                "Model preview selector; view/views and time_ms/sample_ms are aliases and must not be combined."
            ),
        ),
        ("properties", Value::Object(properties)),
    ])
}

fn rational_schema() -> Value {
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!("Positive rational number expressed as num/den."),
        ),
        (
            "properties",
            Value::Object(properties(vec![
                (
                    "num",
                    described(
                        json!({ "type": "integer", "minimum": 1 }),
                        "Numerator (>= 1).",
                    ),
                ),
                (
                    "den",
                    described(
                        json!({ "type": "integer", "minimum": 1 }),
                        "Denominator (>= 1).",
                    ),
                ),
            ])),
        ),
        ("required", json!(["num", "den"])),
    ])
}

pub(super) fn timed_sampling_spec_schema() -> Value {
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!(
                "Timed-media sampling range and rational sample rate, required for export spec.mode=timed_frames."
            ),
        ),
        (
            "properties",
            Value::Object(properties(vec![
                (
                    "track_id",
                    described(
                        json!({ "type": "string", "minLength": 1 }),
                        "Optional video track ID; defaults to the primary video track.",
                    ),
                ),
                (
                    "start_ms",
                    described(
                        json!({ "type": "integer", "minimum": 0 }),
                        "Range start in milliseconds (inclusive).",
                    ),
                ),
                (
                    "end_ms",
                    described(
                        json!({ "type": "integer", "minimum": 1 }),
                        "Range end in milliseconds (exclusive, greater than start_ms).",
                    ),
                ),
                ("sample_rate_hz", rational_schema()),
                (
                    "playback_fps",
                    described(
                        rational_schema(),
                        "Positive rational number expressed as num/den.",
                    ),
                ),
            ])),
        ),
        ("required", json!(["start_ms", "end_ms", "sample_rate_hz"])),
    ])
}

pub(super) fn timed_preview_schema() -> Value {
    object(vec![
        ("type", json!("object")),
        ("additionalProperties", json!(false)),
        (
            "description",
            json!(
                "Timed preview sampling range for timed_media assets; kind must be filmstrip or contact_sheet."
            ),
        ),
        (
            "properties",
            Value::Object(properties(vec![
                (
                    "track_id",
                    described(
                        json!({ "type": "string", "minLength": 1 }),
                        "Optional video track ID; defaults to the primary video track.",
                    ),
                ),
                (
                    "start_ms",
                    described(
                        json!({ "type": "integer", "minimum": 0 }),
                        "Range start in milliseconds (inclusive).",
                    ),
                ),
                (
                    "end_ms",
                    described(
                        json!({ "type": "integer", "minimum": 1 }),
                        "Range end in milliseconds (exclusive, greater than start_ms).",
                    ),
                ),
                ("sample_rate_hz", rational_schema()),
                (
                    "playback_fps",
                    described(
                        rational_schema(),
                        "Positive rational number expressed as num/den.",
                    ),
                ),
            ])),
        ),
        ("required", json!(["start_ms", "end_ms", "sample_rate_hz"])),
    ])
}

/// Optional library selector shared by read-only tools (except
/// `get_capabilities`). In workspace mode it selects a member library by alias
/// or library_id; in single-library mode it must equal the bound library_id.
pub(super) fn library_selector_schema() -> Value {
    described(
        json!({ "type": "string", "minLength": 1 }),
        "Optional library selector: workspace member alias or library_id. Omit to use the workspace default library. In single-library mode it must equal the bound library_id; unknown or non-member libraries return invalid_request with reason library_not_found.",
    )
}

/// Explicit multi-library selection for `search_assets` (workspace mode only).
pub(super) fn libraries_selector_schema() -> Value {
    json!({
        "type": "array",
        "description": "Workspace mode only: explicit multi-library search over 1 or more member aliases or library_ids; mutually exclusive with library. Runs the shared multi-library aggregation and returns per-card library attribution. Single-library mode rejects this field.",
        "items": {
            "type": "string",
            "minLength": 1,
            "description": "Workspace member alias or library_id."
        }
    })
}
