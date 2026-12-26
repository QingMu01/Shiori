//! Row-level checks of restored file refs, versions, deliveries, approvals and tag promotions.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use serde_json::Value;

use super::validate_restore::{ValidationFailure, reference_failure};

pub(super) struct FileRefValidation {
    pub(super) role: String,
    pub(super) ordinal: u32,
    pub(super) blob_sha256: String,
    pub(super) size_bytes: u64,
    pub(super) width: Option<u32>,
    pub(super) height: Option<u32>,
}

pub(super) struct VersionValidation {
    pub(super) version_id: String,
    pub(super) version_number: u32,
    pub(super) frame_map: shiori_api::FrameMapView,
    pub(super) sequences: Vec<shiori_api::SequenceView>,
    pub(super) default_sequence: Option<String>,
    pub(super) version_width: Option<u32>,
    pub(super) version_height: Option<u32>,
    pub(super) file_refs: Vec<FileRefValidation>,
}

pub(super) fn parse_file_role(value: &str) -> Option<String> {
    match value {
        "primary" | "attachment" | "atlas_metadata" | "texture" | "skeleton" | "other"
        | "manifest" | "subtitle" | "model" | "material" | "animation" | "motion"
        | "expression" => Some(value.to_string()),
        _ => None,
    }
}

fn file_role_as_str(role: shiori_api::FileRole) -> &'static str {
    match role {
        shiori_api::FileRole::Primary => "primary",
        shiori_api::FileRole::Attachment => "attachment",
        shiori_api::FileRole::AtlasMetadata => "atlas_metadata",
        shiori_api::FileRole::Texture => "texture",
        shiori_api::FileRole::Skeleton => "skeleton",
        shiori_api::FileRole::Other => "other",
        shiori_api::FileRole::Manifest => "manifest",
        shiori_api::FileRole::Subtitle => "subtitle",
        shiori_api::FileRole::Model => "model",
        shiori_api::FileRole::Material => "material",
        shiori_api::FileRole::Animation => "animation",
        shiori_api::FileRole::Motion => "motion",
        shiori_api::FileRole::Expression => "expression",
    }
}

pub(super) fn validate_version_structure(
    version: &VersionValidation,
) -> Result<(), ValidationFailure> {
    let mut frame_keys = BTreeSet::new();
    for frame in &version.frame_map.frames {
        if frame.key.is_empty() || !frame_keys.insert(frame.key.as_str()) {
            return Err(reference_failure(format!(
                "version {} has duplicate or empty frame key `{}`",
                version.version_id, frame.key
            )));
        }
        let role = file_role_as_str(frame.source_file);
        let file_ref = version.file_refs.iter().find(|file_ref| {
            file_ref.role == role && file_ref.ordinal == frame.source_file_ordinal
        });
        let Some(file_ref) = file_ref else {
            return Err(reference_failure(format!(
                "version {} frame {} references missing file {}",
                version.version_id, frame.key, role
            )));
        };
        let width = file_ref.width.or_else(|| {
            if role == "primary" {
                version.version_width
            } else {
                None
            }
        });
        let height = file_ref.height.or_else(|| {
            if role == "primary" {
                version.version_height
            } else {
                None
            }
        });
        if let (Some(width), Some(height)) = (width, height)
            && (frame.rect.x as u64 + frame.rect.width as u64 > width as u64
                || frame.rect.y as u64 + frame.rect.height as u64 > height as u64)
        {
            return Err(reference_failure(format!(
                "version {} frame {} rect is outside source file bounds",
                version.version_id, frame.key
            )));
        }
        let _ = &file_ref.blob_sha256;
        let _ = file_ref.size_bytes;
    }
    let mut names = BTreeSet::new();
    for sequence in &version.sequences {
        if sequence.name.is_empty() || !names.insert(sequence.name.as_str()) {
            return Err(reference_failure(format!(
                "version {} has duplicate or empty sequence name",
                version.version_id
            )));
        }
        for frame_key in &sequence.frames {
            if !frame_keys.contains(frame_key.as_str()) {
                return Err(reference_failure(format!(
                    "version {} sequence {} references missing frame {}",
                    version.version_id, sequence.name, frame_key
                )));
            }
        }
        let has_fps = sequence.fps.is_some();
        let has_durations = sequence.frame_durations_ms.is_some();
        if has_fps == has_durations {
            return Err(reference_failure(format!(
                "version {} sequence {} must provide exactly one timing mode",
                version.version_id, sequence.name
            )));
        }
        if let Some(fps) = sequence.fps
            && (!fps.is_finite() || fps <= 0.0 || fps > 1000.0)
        {
            return Err(reference_failure(format!(
                "version {} sequence {} has invalid fps",
                version.version_id, sequence.name
            )));
        }
        if let Some(durations) = &sequence.frame_durations_ms
            && (durations.len() != sequence.frames.len() || durations.contains(&0))
        {
            return Err(reference_failure(format!(
                "version {} sequence {} has invalid frame_durations_ms",
                version.version_id, sequence.name
            )));
        }
    }
    if let Some(default_sequence) = &version.default_sequence
        && !names.contains(default_sequence.as_str())
    {
        return Err(reference_failure(format!(
            "version {} default sequence {} does not exist",
            version.version_id, default_sequence
        )));
    }
    Ok(())
}

pub(super) fn validate_deliveries(conn: &Connection) -> Result<(), ValidationFailure> {
    let mut unique_targets: BTreeSet<(String, String)> = BTreeSet::new();
    let mut unique_jobs: BTreeSet<String> = BTreeSet::new();
    let mut delivery_ids: BTreeSet<String> = BTreeSet::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT delivery_id, job_id, root_id, target_relative_path, status,
                        manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                        item_count, output_count, total_bytes, created_at, started_at,
                        delivered_at, failed_at, error_json
                 FROM export_deliveries",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, i64>(11)?,
                    row.get::<_, String>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, Option<String>>(16)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (
            delivery_id,
            job_id,
            root_id,
            target_relative_path,
            status,
            manifest_schema,
            manifest_sha256,
            manifest_size_bytes,
            manifest_json,
            item_count,
            output_count,
            total_bytes,
            created_at,
            started_at,
            delivered_at,
            failed_at,
            error_json,
        ) in rows
        {
            if !unique_targets.insert((root_id.clone(), target_relative_path.clone())) {
                return Err(reference_failure(format!(
                    "export delivery target ({root_id}, {target_relative_path}) is not unique"
                )));
            }
            if !unique_jobs.insert(job_id.clone()) {
                return Err(reference_failure(format!(
                    "export delivery job {job_id} is referenced by multiple deliveries"
                )));
            }
            if created_at.is_empty() || item_count < 0 || output_count < 0 || total_bytes < 0 {
                return Err(reference_failure(format!(
                    "export delivery {delivery_id} has invalid fields"
                )));
            }
            if let Some(raw) = &manifest_json {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!(
                        "export delivery {delivery_id} has invalid manifest_json: {error}"
                    ))
                })?;
            }
            if let Some(raw) = &error_json {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!(
                        "export delivery {delivery_id} has invalid error_json: {error}"
                    ))
                })?;
            }
            match status.as_str() {
                "queued" => {
                    if delivered_at.is_some() || failed_at.is_some() {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} queued state has terminal timestamps"
                        )));
                    }
                }
                "running" => {
                    if started_at.is_none() || delivered_at.is_some() || failed_at.is_some() {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} running state is inconsistent"
                        )));
                    }
                }
                "delivered" => {
                    let manifest_ok = manifest_json.is_some()
                        && manifest_sha256
                            .as_deref()
                            .is_some_and(|value| !value.is_empty())
                        && manifest_schema
                            .as_deref()
                            .is_some_and(|value| !value.is_empty())
                        && manifest_size_bytes.is_some_and(|value| value >= 0)
                        && delivered_at.is_some()
                        && failed_at.is_none()
                        && error_json.is_none();
                    if !manifest_ok {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} delivered state is inconsistent"
                        )));
                    }
                }
                "failed" => {
                    if failed_at.is_none() || error_json.is_none() {
                        return Err(reference_failure(format!(
                            "export delivery {delivery_id} failed state is inconsistent"
                        )));
                    }
                }
                _ => {
                    return Err(reference_failure(format!(
                        "export delivery {delivery_id} has invalid status {status}"
                    )));
                }
            }
            delivery_ids.insert(delivery_id);
        }
    }
    {
        let mut statement = conn
            .prepare(
                "SELECT delivery_id, status, selection_json, error_json
                 FROM export_delivery_items",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        for (delivery_id, status, selection_json, error_json) in rows {
            if !delivery_ids.contains(&delivery_id) {
                return Err(reference_failure(format!(
                    "delivery item references missing delivery {delivery_id}"
                )));
            }
            if !matches!(
                status.as_str(),
                "queued" | "running" | "succeeded" | "failed"
            ) {
                return Err(reference_failure(format!(
                    "delivery item for {delivery_id} has invalid status {status}"
                )));
            }
            serde_json::from_str::<Value>(&selection_json).map_err(|error| {
                reference_failure(format!(
                    "delivery item for {delivery_id} has invalid selection_json: {error}"
                ))
            })?;
            if let Some(raw) = error_json {
                serde_json::from_str::<Value>(&raw).map_err(|error| {
                    reference_failure(format!(
                        "delivery item for {delivery_id} has invalid error_json: {error}"
                    ))
                })?;
            }
        }
    }
    Ok(())
}

pub(super) fn validate_approvals(conn: &Connection) -> Result<(), ValidationFailure> {
    let mut statement = conn
        .prepare(
            "SELECT approval_id, status, params_json, payload_digest, preview_digest,
                    execution_result_json, execution_error_json, decided_by_json
             FROM approvals",
        )
        .map_err(|error| reference_failure(error.to_string()))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| reference_failure(error.to_string()))?;
    for (
        approval_id,
        status,
        params_json,
        payload_digest,
        preview_digest,
        execution_result,
        execution_error,
        decided_by,
    ) in rows
    {
        if !matches!(
            status.as_str(),
            "pending" | "approved" | "denied" | "expired" | "revoked" | "consumed"
        ) {
            return Err(reference_failure(format!(
                "approval {approval_id} has invalid status {status}"
            )));
        }
        serde_json::from_str::<Value>(&params_json).map_err(|error| {
            reference_failure(format!(
                "approval {approval_id} has invalid params_json: {error}"
            ))
        })?;
        if payload_digest.is_empty() || preview_digest.is_empty() {
            return Err(reference_failure(format!(
                "approval {approval_id} has an empty digest"
            )));
        }
        for (label, raw) in [
            ("execution_result_json", execution_result.as_deref()),
            ("execution_error_json", execution_error.as_deref()),
            ("decided_by_json", decided_by.as_deref()),
        ] {
            if let Some(raw) = raw {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    reference_failure(format!(
                        "approval {approval_id} has invalid {label}: {error}"
                    ))
                })?;
            }
        }
    }
    Ok(())
}

pub(super) fn validate_tag_promotions(
    conn: &Connection,
    asset_ids: &BTreeSet<String>,
    versions_by_id: &BTreeMap<String, String>,
) -> Result<(), ValidationFailure> {
    let promotions: Vec<(i64, String, String, String, Vec<String>)> = {
        let mut statement = conn
            .prepare(
                "SELECT promotion_id, batch_key, asset_id, version_id, tags_json
                 FROM tag_promotions",
            )
            .map_err(|error| reference_failure(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|error| reference_failure(error.to_string()))?;
        let mut output = Vec::new();
        for (promotion_id, batch_key, asset_id, version_id, tags_json) in rows {
            let tags: Vec<String> = serde_json::from_str(&tags_json).map_err(|error| {
                reference_failure(format!(
                    "tag promotion {promotion_id} has invalid tags_json: {error}"
                ))
            })?;
            output.push((promotion_id, batch_key, asset_id, version_id, tags));
        }
        output
    };
    let promotion_map: BTreeMap<i64, (&str, &str, &str, &[String])> = promotions
        .iter()
        .map(|(id, batch, asset, version, tags)| {
            (
                *id,
                (
                    batch.as_str(),
                    asset.as_str(),
                    version.as_str(),
                    tags.as_slice(),
                ),
            )
        })
        .collect();
    let mut ownership: BTreeSet<(i64, String)> = BTreeSet::new();
    let mut statement = conn
        .prepare(
            "SELECT promotion_id, asset_id, tag, batch_key, version_id
             FROM tag_promotion_tags",
        )
        .map_err(|error| reference_failure(error.to_string()))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|error| reference_failure(error.to_string()))?;
    for (promotion_id, asset_id, tag, batch_key, version_id) in rows {
        let Some((promo_batch, promo_asset, promo_version, promo_tags)) =
            promotion_map.get(&promotion_id)
        else {
            return Err(reference_failure(format!(
                "tag promotion ownership references missing promotion {promotion_id}"
            )));
        };
        if promo_batch != &batch_key
            || promo_asset != &asset_id
            || promo_version != &version_id
            || !promo_tags.contains(&tag)
        {
            return Err(reference_failure(format!(
                "tag promotion ownership for promotion {promotion_id} tag {tag} is inconsistent"
            )));
        }
        if !asset_ids.contains(&asset_id) {
            return Err(reference_failure(format!(
                "tag promotion ownership references missing asset {asset_id}"
            )));
        }
        match versions_by_id.get(&version_id) {
            Some(owner) if owner == &asset_id => {}
            _ => {
                return Err(reference_failure(format!(
                    "tag promotion ownership references missing version {version_id}"
                )));
            }
        }
        if !ownership.insert((promotion_id, tag)) {
            return Err(reference_failure(format!(
                "duplicate tag promotion ownership for promotion {promotion_id}"
            )));
        }
    }
    for (promotion_id, _, _, _, tags) in &promotions {
        for tag in tags {
            if !ownership.contains(&(*promotion_id, tag.clone())) {
                return Err(reference_failure(format!(
                    "tag promotion {promotion_id} missing ownership row for tag {tag}"
                )));
            }
        }
    }
    Ok(())
}
