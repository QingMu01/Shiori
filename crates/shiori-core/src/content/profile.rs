//! Lazy profile rebuilding, capability synthesis and target resolution.

use std::path::Path;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::LifecycleState;
use shiori_api::{
    ApiError, AssetClass, ContentCapabilityView, ContentParseState, ContentPreviewState,
    ContentProfileView, ContentToolView, ErrorCode, FileRole, FrameStructureMode, TechnicalFacts,
};

use super::detect::{limit_error, mime_for_path_and_bytes, parse_package};
use super::registry::format_descriptor;
use super::store::{
    StoredContentProfile, TimedUnitInput, canonical_json_string, deterministic_unit_id,
    insert_parsed_content_tx, load_profile_view, load_units, timed_unit_from_row,
    timed_unit_kind_order,
};
use super::{FormatDescriptor, MAX_CONTENT_UNITS, PackageFile, model, tools};
use crate::assets::{self, VersionRow};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

#[allow(clippy::too_many_arguments)]
pub(crate) fn replace_timed_units_tx(
    conn: &Connection,
    version_id: &str,
    asset_id: &str,
    kind: &str,
    match_track: Option<&str>,
    match_locator: Option<(&str, &Value)>,
    units: &[TimedUnitInput],
    now_text: &str,
) -> Result<(), ApiError> {
    let existing = load_units(conn, version_id, None)?;
    let managed_kind = |candidate: &str| {
        matches!(
            candidate,
            "subtitle_cue" | "transcript_segment" | "ocr_frame"
        ) || candidate == kind
    };
    let mut combined: Vec<TimedUnitInput> = Vec::new();
    let mut managed_ids: Vec<String> = Vec::new();
    let mut non_managed_orders: Vec<u32> = Vec::new();
    let mut replaced_any = false;
    for unit in existing {
        if !managed_kind(&unit.kind) {
            non_managed_orders.push(unit.order_index);
            continue;
        }
        managed_ids.push(unit.unit_id.clone());
        let same_kind = unit.kind == kind;
        let same_track = match_track.is_none_or(|track| unit.track_id.as_deref() == Some(track));
        let same_locator = match_locator.is_none_or(|(key, value)| {
            unit.locator
                .get(key)
                .map(crate::storage::store::canonical_json)
                == Some(crate::storage::store::canonical_json(value))
        });
        if same_kind && same_track && same_locator {
            replaced_any = true;
            continue;
        }
        combined.push(timed_unit_from_row(unit));
    }
    let replacing_count = units.len();
    combined.extend(units.iter().cloned());
    // Deterministic global order: fixed kind groups, then track, timeline and
    // locator. Identical reruns sort identically, so ids stay stable.
    let mut keyed: Vec<(u8, String, u64, u64, String, TimedUnitInput)> = combined
        .into_iter()
        .map(|unit| {
            let locator_json = canonical_json_string(&unit.locator);
            (
                timed_unit_kind_order(&unit.kind),
                unit.track_id.clone().unwrap_or_default(),
                unit.start_ms.unwrap_or(u64::MAX),
                unit.end_ms.unwrap_or(u64::MAX),
                locator_json,
                unit,
            )
        })
        .collect();
    keyed.sort_by(|left, right| {
        (
            left.0,
            &left.1,
            left.2,
            left.3,
            &left.4,
            left.5.ordinal,
            left.5.relative_path.as_deref(),
        )
            .cmp(&(
                right.0,
                &right.1,
                right.2,
                right.3,
                &right.4,
                right.5.ordinal,
                right.5.relative_path.as_deref(),
            ))
    });
    for unit_id in &managed_ids {
        crate::storage::db::map_db(
            "timed content unit delete",
            conn.execute(
                "DELETE FROM content_units WHERE version_id = ?1 AND unit_id = ?2",
                params![version_id, unit_id],
            ),
        )?;
    }
    let base_order = non_managed_orders
        .into_iter()
        .max()
        .map(|value| value.saturating_add(1))
        .unwrap_or(0);
    let available = (MAX_CONTENT_UNITS as u32).saturating_sub(base_order) as usize;
    let mut order_index = base_order;
    for (_, _, _, _, locator_json, parsed_unit) in keyed.into_iter().take(available) {
        let unit_id =
            deterministic_unit_id(version_id, order_index, &parsed_unit.kind, &locator_json);
        let metadata_json = canonical_json_string(&parsed_unit.metadata);
        let text_sha256 = parsed_unit
            .text
            .as_ref()
            .map(|text| sha256_hex(text.as_bytes()));
        crate::storage::db::map_db(
            "timed content unit insert",
            conn.execute(
                "INSERT OR REPLACE INTO content_units(
                    unit_id, version_id, asset_id, file_role, ordinal, relative_path,
                    unit_kind, locator_json, text, text_sha256, order_index, metadata_json,
                    created_at, track_id, start_ms, end_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    unit_id,
                    version_id,
                    asset_id,
                    assets::role_as_str(parsed_unit.file_role),
                    parsed_unit.ordinal as i64,
                    parsed_unit.relative_path,
                    parsed_unit.kind,
                    locator_json,
                    parsed_unit.text,
                    text_sha256,
                    order_index as i64,
                    metadata_json,
                    now_text,
                    parsed_unit.track_id,
                    parsed_unit.start_ms.map(|value| value as i64),
                    parsed_unit.end_ms.map(|value| value as i64),
                ],
            ),
        )?;
        order_index = order_index.saturating_add(1);
    }
    if replacing_count > 0 || replaced_any || !managed_ids.is_empty() {
        crate::storage::store::set_setting(conn, "search_documents_reconcile", "true")?;
    }
    Ok(())
}

pub(crate) fn profile_capability_from_stored(
    stored: &StoredContentProfile,
) -> ContentCapabilityView {
    let profile = &stored.profile;
    let descriptor = format_descriptor(&profile.format_id);
    let supported =
        profile.parse_state != ContentParseState::Unsupported || profile.format_id != "opaque";
    let (supported_versions, preview_via, descriptor_limits, tools_caps) = match descriptor {
        Some(desc) => (
            desc.supported_versions
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>(),
            if desc.capabilities.frames {
                Some("previews.get".to_string())
            } else if desc.asset_class == AssetClass::TimedMedia {
                Some("previews.timed".to_string())
            } else if desc.asset_class == AssetClass::Model {
                if desc.capabilities.preview {
                    Some("previews.model".to_string())
                } else {
                    Some("content.preview".to_string())
                }
            } else {
                None
            },
            desc.limitations
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>(),
            desc.tool_ids,
        ),
        None => (Vec::new(), None, Vec::new(), &[][..]),
    };
    let mut limitations = descriptor_limits;
    for limit in &stored.limitations {
        if !limitations.contains(limit) {
            limitations.push(limit.clone());
        }
    }
    let mut tools = profile.tools.clone();
    for tool_id in tools_caps {
        if !tools.iter().any(|tool| tool.id == *tool_id) {
            tools.push(ContentToolView {
                id: (*tool_id).to_string(),
                required: true,
                available: false,
                version: None,
            });
        }
    }
    let message = match profile.parse_state {
        ContentParseState::Parsed => "format parsed with locatable content".to_string(),
        ContentParseState::Partial => {
            "format parsed with warnings; some content may be unavailable".to_string()
        }
        ContentParseState::Unsupported => {
            "unsupported format; source bytes are readable and exportable".to_string()
        }
        ContentParseState::ToolMissing => {
            "format recognized but a required external tool is not available".to_string()
        }
        ContentParseState::Failed => {
            "format parser failed; source bytes remain readable".to_string()
        }
    };
    ContentCapabilityView {
        supported,
        asset_class: descriptor
            .map(|desc| desc.asset_class)
            .unwrap_or(AssetClass::Opaque),
        format_id: profile.format_id.clone(),
        format_version: profile.format_version.clone(),
        subtype: profile.subtype.clone(),
        parse_state: profile.parse_state,
        preview_state: profile.preview_state,
        supported_versions,
        limitations,
        tools,
        preview_via,
        message,
    }
}

fn synthesize_still_image_profile(
    version: &VersionRow,
    asset_class: AssetClass,
    mime: &str,
) -> StoredContentProfile {
    let format_id = crate::content::still_image_format_id(mime).unwrap_or("png");
    let (parser_id, parser_version, limitation) = match format_id {
        "jpeg" => (
            "shiori-jpeg-frames",
            "1",
            "JPEG assets are rendered through previews.get; content units are not generated"
                .to_string(),
        ),
        "psd" => (
            "shiori-psd-frames",
            "1",
            "only the PSD composite image is decoded; layers are not exposed".to_string(),
        ),
        _ => (
            "shiori-png-frames",
            "1",
            format!(
                "PNG {} assets are rendered through previews.get; content units are not generated",
                assets::asset_class_as_str(asset_class)
            ),
        ),
    };
    let mode = version.frame_map.mode;
    let mode_name = match mode {
        FrameStructureMode::Single => "single",
        FrameStructureMode::Grid => "grid",
        FrameStructureMode::Explicit => "explicit",
        FrameStructureMode::Files => "files",
        FrameStructureMode::None => "none",
    };
    StoredContentProfile {
        profile: ContentProfileView {
            format_id: format_id.to_string(),
            format_version: Some("1.0".to_string()),
            subtype: Some(mode_name.to_string()),
            parser_id: parser_id.to_string(),
            parser_version: parser_version.to_string(),
            parse_state: ContentParseState::Parsed,
            preview_state: ContentPreviewState::Ready,
            statistics: json!({
                "frame_structure_mode": mode_name,
                "slot_count": version.summary.slot_count,
                "sequence_count": version.sequences.len(),
            }),
            warnings: Vec::new(),
            dependencies: Vec::new(),
            tools: Vec::new(),
            created_at: version.created_at.clone(),
            updated_at: version.created_at.clone(),
        },
        limitations: vec![limitation],
    }
}

pub(super) fn png_capability(
    profile: &StoredContentProfile,
    asset_class: AssetClass,
) -> ContentCapabilityView {
    ContentCapabilityView {
        supported: true,
        asset_class,
        format_id: profile.profile.format_id.clone(),
        format_version: profile.profile.format_version.clone(),
        subtype: profile.profile.subtype.clone(),
        parse_state: profile.profile.parse_state,
        preview_state: profile.profile.preview_state,
        supported_versions: vec!["1.0".to_string()],
        limitations: profile.limitations.clone(),
        tools: Vec::new(),
        preview_via: Some("previews.get".to_string()),
        message: "frame asset; use previews.get for rendered frame previews".to_string(),
    }
}

/// Loads the immutable version package bytes for lazy re-derivation.
pub(crate) fn package_files_for_version(
    state: &CoreState,
    version: &VersionRow,
) -> Result<Vec<PackageFile>, ApiError> {
    let count = version.file_refs.len();
    let primary_index = version
        .file_refs
        .iter()
        .position(|file_ref| file_ref.role == FileRole::Primary);
    let mut order: Vec<usize> = (0..count).collect();
    if let Some(primary) = primary_index {
        order.retain(|index| *index != primary);
        order.insert(0, primary);
    }
    let mut slots: Vec<Option<PackageFile>> = (0..count).map(|_| None).collect();
    let mut model_package = false;
    let mut texture_budget = model::TextureBudget::new();
    for index in order {
        let file_ref = &version.file_refs[index];
        let path = crate::storage::blob::blob_path(state.library.root(), &file_ref.blob_sha256);
        let bytes = std::fs::read(&path).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to read content blob: {error}"),
            )
        })?;
        if bytes.len() as u64 > crate::preview::media::MAX_IMPORT_SOURCE_BYTES {
            return Err(limit_error(
                "source_bytes",
                format!(
                    "source file exceeds the {} MiB limit",
                    crate::preview::media::MAX_IMPORT_SOURCE_BYTES / (1024 * 1024)
                ),
                crate::preview::media::MAX_IMPORT_SOURCE_BYTES,
            ));
        }
        let actual_sha = sha256_hex(&bytes);
        let relative_path = file_ref
            .relative_path
            .clone()
            .unwrap_or_else(|| file_ref.name.clone());
        let mime = if file_ref.mime.is_empty() {
            mime_for_path_and_bytes(&file_ref.name, &bytes)
        } else {
            file_ref.mime.clone()
        };
        if Some(index) == primary_index {
            model_package = model::primary_indicates_model_package(&relative_path, &mime, &bytes);
        }
        let technical_facts = file_ref
            .technical_facts
            .clone()
            .unwrap_or_else(|| neutral_facts(mime.clone(), bytes.len() as u64, actual_sha.clone()));
        let pixels = if crate::content::is_still_image_mime(&mime) {
            if model_package {
                texture_budget.reserve_source_bytes(bytes.len() as u64)?;
            }
            let decoded =
                crate::preview::media::decode_still_image_bytes(&mime, &bytes).map_err(|_| {
                    ApiError::new(
                        ErrorCode::InvalidRequest,
                        "image file is not a valid still image",
                    )
                    .with_detail("reason", "invalid_image")
                    .with_detail("file_role", assets::role_as_str(file_ref.role))
                    .with_detail("file_ordinal", file_ref.ordinal)
                })?;
            if model_package {
                texture_budget.reserve_dimensions(decoded.width, decoded.height)?;
            }
            Some(decoded)
        } else {
            None
        };
        slots[index] = Some(PackageFile {
            role: file_ref.role,
            ordinal: file_ref.ordinal,
            relative_path,
            name: file_ref.name.clone(),
            mime,
            bytes,
            sha256: actual_sha,
            size_bytes: file_ref.size_bytes,
            technical_facts,
            pixels,
        });
    }
    Ok(slots.into_iter().flatten().collect())
}

/// Technical facts for non-raster files: neutral zero geometry, real MIME,
/// size and hash.
pub fn neutral_facts(mime: String, size_bytes: u64, sha256: String) -> TechnicalFacts {
    TechnicalFacts {
        mime,
        size_bytes,
        sha256,
        source_width: 0,
        source_height: 0,
        has_alpha_channel: false,
        total_pixel_count: 0,
        transparent_pixel_count: 0,
        is_fully_opaque: false,
    }
}

pub(crate) fn resolve_content_target(
    state: &CoreState,
    auth: &AuthContext,
    asset_id: &str,
    version_id: Option<&str>,
) -> Result<(assets::AssetRow, VersionRow), ApiError> {
    let conn = state.db.lock();
    let Some(asset) = assets::load_asset(&conn, asset_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if asset.lifecycle == LifecycleState::Purged {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let version_id = match version_id {
        Some(id) => id.to_string(),
        None => asset
            .current_version_id
            .clone()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
    };
    let Some(version) = assets::load_version(&conn, &version_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if version.asset_id != asset.asset_id {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    if !version
        .file_refs
        .iter()
        .any(|file_ref| file_ref.role == FileRole::Primary)
    {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    Ok((asset, version))
}

fn current_tool_views(
    library_root: Option<&Path>,
    descriptor: &FormatDescriptor,
) -> Vec<ContentToolView> {
    if descriptor.tool_ids.is_empty() {
        return Vec::new();
    }
    let mut media: Option<tools::MediaTools> = None;
    let mut pdftotext: Option<tools::ToolProbe> = None;
    let mut unzip: Option<tools::ToolProbe> = None;
    for tool_id in descriptor.tool_ids {
        match *tool_id {
            "ffmpeg" | "ffprobe" => {
                let _ = media.get_or_insert_with(|| tools::probe_media_tools(library_root));
            }
            "pdftotext" => {
                let _ = pdftotext.get_or_insert_with(tools::probe_pdftotext);
            }
            "unzip" => {
                let _ = unzip.get_or_insert_with(tools::probe_unzip);
            }
            _ => {}
        }
    }
    descriptor
        .tool_ids
        .iter()
        .map(|tool_id| {
            let required = descriptor.required_tools.contains(tool_id);
            match *tool_id {
                "ffmpeg" => media
                    .as_ref()
                    .map(|tools| tools.ffmpeg.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                "ffprobe" => media
                    .as_ref()
                    .map(|tools| tools.ffprobe.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                "pdftotext" => pdftotext
                    .as_ref()
                    .map(|probe| probe.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                "unzip" => unzip
                    .as_ref()
                    .map(|probe| probe.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                other => unavailable_tool_view(other, required),
            }
        })
        .collect()
}

fn unavailable_tool_view(id: &str, required: bool) -> ContentToolView {
    ContentToolView {
        id: id.to_string(),
        required,
        available: false,
        version: None,
    }
}

fn profile_needs_reparse(library_root: Option<&Path>, stored: &StoredContentProfile) -> bool {
    let Some(descriptor) = format_descriptor(&stored.profile.format_id) else {
        return false;
    };
    if descriptor.tool_ids.is_empty() {
        return false;
    }
    if matches!(
        stored.profile.parse_state,
        ContentParseState::Parsed | ContentParseState::Partial
    ) && descriptor.required_tools.iter().any(|required| {
        !stored
            .profile
            .tools
            .iter()
            .any(|tool| tool.id == *required && tool.available)
    }) {
        return true;
    }
    let current = current_tool_views(library_root, descriptor);
    for tool in current {
        match stored.profile.tools.iter().find(|item| item.id == tool.id) {
            Some(stored_tool) => {
                if stored_tool.available != tool.available || stored_tool.version != tool.version {
                    return true;
                }
            }
            None => return true,
        }
    }
    false
}

pub(crate) fn ensure_profile(
    state: &CoreState,
    asset: &assets::AssetRow,
    version: &VersionRow,
) -> Result<(StoredContentProfile, bool), ApiError> {
    let existing = {
        let conn = state.db.lock();
        load_profile_view(&conn, &version.version_id)?
    };
    if let Some(profile) = existing
        && !profile_needs_reparse(Some(state.library.root()), &profile)
    {
        return Ok((profile, false));
    }
    let primary_ref = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if crate::content::is_still_image_mime(&primary_ref.mime) {
        return Ok((
            synthesize_still_image_profile(version, asset.asset_class, &primary_ref.mime),
            true,
        ));
    }
    // Derived content is cleared by backup restore; re-derive it lazily from
    // the authoritative immutable version package outside any database lock.
    let files = package_files_for_version(state, version)?;
    let Some(primary) = files
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .cloned()
    else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let temp_dir = state.library.root().join("tmp").join("content");
    let parsed = parse_package(&primary, &files, &temp_dir)?;
    let now_text = now_rfc3339();
    {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        insert_parsed_content_tx(
            &tx,
            &version.version_id,
            &asset.asset_id,
            &parsed,
            &now_text,
        )?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    let conn = state.db.lock();
    let stored = load_profile_view(&conn, &version.version_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "content profile reload failed"))?;
    Ok((stored, false))
}
