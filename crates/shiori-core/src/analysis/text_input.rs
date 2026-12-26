//! Text / OCR / visual inputs handed to providers and the per-task input digests.

use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};
use shiori_api::{ApiError, ErrorCode, FileRole, Rect};

use super::semantic::current_semantic_evidence;
use super::serialize_value;
use super::units::current_ocr_entries;
use crate::assets::{AssetRow, VersionRow};
use crate::process::auth::sha256_hex;

#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub(crate) struct OcrTextEntry {
    pub frame_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    pub region: Rect,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub(crate) struct OcrTextInputEntry {
    pub frame_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    pub region: Rect,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub(crate) struct TextInputData {
    pub(super) title: Option<String>,
    pub(super) summary: Option<String>,
    pub(super) description: Option<String>,
    pub(super) category: Option<String>,
    pub(super) series: Option<String>,
    pub(super) applicable_scenes: Vec<String>,
    pub(super) avoid_scenes: Vec<String>,
    pub(super) notes: Option<String>,
    pub(super) tags: Vec<String>,
    pub(super) aliases: Vec<String>,
    pub(super) semantic_summary: Option<String>,
    pub(super) semantic_tags: Vec<String>,
    pub(super) ocr: Vec<OcrTextInputEntry>,
}

impl TextInputData {
    pub(super) fn digest(&self) -> Result<String, ApiError> {
        let value = serialize_value(self)?;
        Ok(sha256_hex(crate::storage::store::canonical_json(&value)))
    }

    pub(super) fn render_text(&self) -> String {
        fn scalar(label: &str, value: &Option<String>) -> Option<String> {
            value
                .as_ref()
                .filter(|text| !text.trim().is_empty())
                .map(|text| format!("{label}: {text}"))
        }
        fn list(label: &str, values: &[String]) -> Option<String> {
            if values.is_empty() {
                None
            } else {
                Some(format!("{label}: {}", values.join(", ")))
            }
        }
        let mut lines = Vec::new();
        for (label, value) in [
            ("title", &self.title),
            ("summary", &self.summary),
            ("description", &self.description),
            ("category", &self.category),
            ("series", &self.series),
        ] {
            if let Some(line) = scalar(label, value) {
                lines.push(line);
            }
        }
        for (label, values) in [
            ("applicable_scenes", &self.applicable_scenes),
            ("avoid_scenes", &self.avoid_scenes),
            ("tags", &self.tags),
            ("aliases", &self.aliases),
            ("semantic_tags", &self.semantic_tags),
        ] {
            if let Some(line) = list(label, values) {
                lines.push(line);
            }
        }
        for (label, value) in [
            ("notes", &self.notes),
            ("semantic_summary", &self.semantic_summary),
        ] {
            if let Some(line) = scalar(label, value) {
                lines.push(line);
            }
        }
        for entry in &self.ocr {
            let frame_key = match &entry.track_id {
                Some(track_id) => format!("{track_id}:{}", entry.frame_key),
                None => entry.frame_key.clone(),
            };
            lines.push(format!(
                "ocr: {}@{},{},{},{} {}",
                frame_key,
                entry.region.x,
                entry.region.y,
                entry.region.width,
                entry.region.height,
                entry.text
            ));
        }
        lines.join("\n")
    }
}

fn text_aliases(conn: &Connection, tags: &[String]) -> Result<Vec<String>, ApiError> {
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let mut statement = crate::storage::db::map_db(
        "controlled terms prepare",
        conn.prepare("SELECT canonical, aliases_json FROM controlled_terms ORDER BY canonical"),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("controlled terms query", rows)?;
    let lowered: Vec<String> = tags.iter().map(|tag| tag.trim().to_lowercase()).collect();
    let mut aliases = Vec::new();
    for (canonical, aliases_json) in rows {
        let list: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
        let canonical_lower = canonical.trim().to_lowercase();
        let matched = lowered.iter().any(|tag| {
            tag == &canonical_lower || list.iter().any(|alias| alias.trim().to_lowercase() == *tag)
        });
        if matched {
            for alias in list {
                let trimmed = alias.trim().to_string();
                if !trimmed.is_empty() && !aliases.contains(&trimmed) {
                    aliases.push(trimmed);
                }
            }
        }
    }
    Ok(aliases)
}

fn load_semantic_suggestion(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    version: &VersionRow,
) -> Result<Option<Value>, ApiError> {
    let _ = version_id;
    Ok(current_semantic_evidence(conn, asset_id, version)?.map(|evidence| evidence.suggestion))
}

pub(crate) fn text_input_for(
    conn: &Connection,
    asset: &AssetRow,
    version: &VersionRow,
) -> Result<TextInputData, ApiError> {
    let metadata = &asset.metadata;
    let suggestion = load_semantic_suggestion(conn, &asset.asset_id, &version.version_id, version)?;
    let semantic_summary = suggestion
        .as_ref()
        .and_then(|value| value.get("summary"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let semantic_tags = suggestion
        .as_ref()
        .and_then(|value| value.get("tags"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let aliases = text_aliases(conn, &metadata.tags)?;
    let ocr = current_ocr_entries(conn, &asset.asset_id, version)?
        .into_iter()
        .map(|entry| OcrTextInputEntry {
            frame_key: entry.frame_key,
            track_id: entry.track_id,
            region: entry.region,
            text: entry.text,
        })
        .collect();
    Ok(TextInputData {
        title: metadata.title.clone(),
        summary: metadata.summary.clone(),
        description: metadata.description.clone(),
        category: metadata.category.clone(),
        series: metadata.series.clone(),
        applicable_scenes: metadata.applicable_scenes.clone(),
        avoid_scenes: metadata.avoid_scenes.clone(),
        notes: metadata.notes.clone(),
        tags: metadata.tags.clone(),
        aliases,
        semantic_summary,
        semantic_tags,
        ocr,
    })
}

pub(crate) fn text_digest_for(
    conn: &Connection,
    asset: &AssetRow,
    version: &VersionRow,
) -> Result<String, ApiError> {
    text_input_for(conn, asset, version)?.digest()
}

fn frame_render_digest(
    version: &VersionRow,
    frame: &shiori_api::FrameView,
    provider_identity: &(String, String, String),
) -> Result<String, ApiError> {
    let file_ref = version
        .file_refs
        .iter()
        .find(|file| file.role == frame.source_file && file.ordinal == frame.source_file_ordinal)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "frame source file is missing"))?;
    let mut payload = json!({
        "renderer": { "id": "shiori-frame-preview", "version": "1" },
        "provider_id": provider_identity.0,
        "model": provider_identity.1,
        "model_version": provider_identity.2,
        "source_blob_sha256": file_ref.blob_sha256,
        "frame_key": frame.key,
        "rect": serialize_value(&frame.rect)?,
        "rotated": frame.rotated.unwrap_or(false),
        "trim": frame.trim.map(|rect| serialize_value(&rect)).transpose()?,
        "source_size": frame.source_size.map(|size| serialize_value(&size)).transpose()?,
        "pivot": frame.pivot.map(|pivot| serialize_value(&pivot)).transpose()?,
        "empty": frame.empty,
    });
    if let Some(object) = payload.as_object_mut() {
        if frame.source_file != FileRole::Primary {
            object.insert(
                "source_file".to_string(),
                json!(crate::assets::role_as_str(frame.source_file)),
            );
        }
        if frame.source_file_ordinal != 0 {
            object.insert(
                "source_file_ordinal".to_string(),
                json!(frame.source_file_ordinal),
            );
        }
    }
    Ok(sha256_hex(crate::storage::store::canonical_json(&payload)))
}

pub(crate) fn visual_digest_for(
    version: &VersionRow,
    frame: &shiori_api::FrameView,
    provider_identity: &(String, String, String),
) -> Result<String, ApiError> {
    frame_render_digest(version, frame, provider_identity)
}

pub(crate) fn ocr_digest_for(
    version: &VersionRow,
    frame: &shiori_api::FrameView,
    provider_identity: &(String, String, String),
) -> Result<String, ApiError> {
    frame_render_digest(version, frame, provider_identity)
}
