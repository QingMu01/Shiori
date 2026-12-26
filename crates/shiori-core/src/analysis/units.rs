//! Stored OCR readers, unit specs derived from a version and result validity checks.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use shiori_api::{ApiError, AssetClass, Rect, TaskKind};

use super::ProviderIdentity;
use super::index_head::{EffectiveProvider, resolve_effective_provider};
use super::providers::ProviderRow;
use super::semantic::semantic_plan;
use super::text_input::{OcrTextEntry, ocr_digest_for, text_digest_for, visual_digest_for};
use super::timed_units::{
    applicable_timed_frames, timed_frame_digest_for, transcription_digest_for,
    transcription_segments, version_is_timed,
};
use crate::assets::{self, AssetRow, VersionRow};

#[derive(Debug, serde::Deserialize)]
struct StoredOcrResult {
    #[serde(default)]
    frame_key: Option<String>,
    regions: Vec<StoredOcrRegion>,
}

#[derive(Debug, serde::Deserialize)]
struct StoredOcrRegion {
    text: String,
    region: Rect,
    #[serde(default)]
    confidence: Option<f64>,
}

/// Number of applicable frames of the version that have a current valid OCR
/// result under the effective provider, including results with no regions.
pub(crate) fn current_ocr_frame_count(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
) -> Result<u64, ApiError> {
    let provider = resolve_effective_provider(conn, TaskKind::Ocr)?;
    let Some(provider_row) = provider.provider() else {
        return Ok(0);
    };
    let identity = (
        provider_row.provider_id.clone(),
        provider_row.model.clone(),
        provider_row.version.clone(),
    );
    let timed = version_is_timed(conn, &version.version_id)?;
    let mut count = 0u64;
    if timed {
        for timed_frame in applicable_timed_frames(conn, &version.version_id)? {
            let key = timed_frame.analysis_key();
            let digest = timed_frame_digest_for(
                &version.version_id,
                &timed_frame.track,
                &timed_frame.frame,
                &identity,
            );
            let exists: Option<i64> = crate::storage::db::map_db(
                "timed ocr result exists lookup",
                conn.query_row(
                    "SELECT 1 FROM analysis_results
                     WHERE task_kind = 'ocr' AND asset_id = ?1 AND version_id = ?2
                       AND frame_key = ?3 AND input_digest = ?4
                       AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                     LIMIT 1",
                    params![
                        asset_id,
                        version.version_id,
                        key,
                        digest,
                        provider_row.provider_id,
                        provider_row.model,
                        provider_row.version
                    ],
                    |row| row.get(0),
                )
                .optional(),
            )?;
            if exists.is_some() {
                count += 1;
            }
        }
        return Ok(count);
    }
    for frame in applicable_frames(version) {
        let digest = ocr_digest_for(version, &frame, &identity)?;
        let exists: Option<i64> = crate::storage::db::map_db(
            "ocr result exists lookup",
            conn.query_row(
                "SELECT 1 FROM analysis_results
                 WHERE task_kind = 'ocr' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 LIMIT 1",
                params![
                    asset_id,
                    version.version_id,
                    frame.key,
                    digest,
                    provider_row.provider_id,
                    provider_row.model,
                    provider_row.version
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if exists.is_some() {
            count += 1;
        }
    }
    Ok(count)
}

/// Returns the current valid OCR regions for all applicable frames of the
/// version under the effective OCR provider, sorted deterministically.
pub(crate) fn current_ocr_entries(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
) -> Result<Vec<OcrTextEntry>, ApiError> {
    let provider = resolve_effective_provider(conn, TaskKind::Ocr)?;
    let Some(provider_row) = provider.provider() else {
        return Ok(Vec::new());
    };
    let identity = (
        provider_row.provider_id.clone(),
        provider_row.model.clone(),
        provider_row.version.clone(),
    );
    current_ocr_entries_for_identity(conn, asset_id, version, &identity)
}

/// Snapshot variant that reuses the OCR provider identity already resolved for
/// a search snapshot instead of resolving it per candidate.
pub(crate) fn current_ocr_entries_for_identity(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
    identity: &ProviderIdentity,
) -> Result<Vec<OcrTextEntry>, ApiError> {
    let timed = version_is_timed(conn, &version.version_id)?;
    let mut entries = Vec::new();
    if timed {
        for timed_frame in applicable_timed_frames(conn, &version.version_id)? {
            let key = timed_frame.analysis_key();
            let raw_key = timed_frame.frame.frame_key.clone();
            let track_id = timed_frame.track.track_id.clone();
            let digest = timed_frame_digest_for(
                &version.version_id,
                &timed_frame.track,
                &timed_frame.frame,
                identity,
            );
            let raw: Option<String> = crate::storage::db::map_db(
                "timed ocr result lookup",
                conn.query_row(
                    "SELECT result_json FROM analysis_results
                     WHERE task_kind = 'ocr' AND asset_id = ?1 AND version_id = ?2
                       AND frame_key = ?3 AND input_digest = ?4
                       AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                     ORDER BY created_at DESC LIMIT 1",
                    params![
                        asset_id,
                        version.version_id,
                        key,
                        digest,
                        identity.0,
                        identity.1,
                        identity.2
                    ],
                    |row| row.get(0),
                )
                .optional(),
            )?;
            let Some(raw) = raw else {
                continue;
            };
            let Ok(stored) = serde_json::from_str::<StoredOcrResult>(&raw) else {
                continue;
            };
            if stored
                .frame_key
                .as_deref()
                .is_some_and(|value| value != raw_key)
            {
                continue;
            }
            for region in stored.regions {
                entries.push(OcrTextEntry {
                    frame_key: raw_key.clone(),
                    track_id: Some(track_id.clone()),
                    region: region.region,
                    text: region.text,
                    confidence: region.confidence,
                });
            }
        }
        entries.sort_by(|left, right| {
            left.track_id
                .cmp(&right.track_id)
                .then_with(|| left.frame_key.cmp(&right.frame_key))
                .then_with(|| left.region.y.cmp(&right.region.y))
                .then_with(|| left.region.x.cmp(&right.region.x))
                .then_with(|| left.region.width.cmp(&right.region.width))
                .then_with(|| left.region.height.cmp(&right.region.height))
                .then_with(|| left.text.cmp(&right.text))
        });
        return Ok(entries);
    }
    for frame in applicable_frames(version) {
        let digest = ocr_digest_for(version, &frame, identity)?;
        let raw: Option<String> = crate::storage::db::map_db(
            "ocr result lookup",
            conn.query_row(
                "SELECT result_json FROM analysis_results
                 WHERE task_kind = 'ocr' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 ORDER BY created_at DESC LIMIT 1",
                params![
                    asset_id,
                    version.version_id,
                    frame.key,
                    digest,
                    identity.0,
                    identity.1,
                    identity.2
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        let Some(raw) = raw else {
            continue;
        };
        let Ok(stored) = serde_json::from_str::<StoredOcrResult>(&raw) else {
            continue;
        };
        if stored
            .frame_key
            .as_deref()
            .is_some_and(|key| key != frame.key)
        {
            continue;
        }
        for region in stored.regions {
            entries.push(OcrTextEntry {
                frame_key: frame.key.clone(),
                track_id: None,
                region: region.region,
                text: region.text,
                confidence: region.confidence,
            });
        }
    }
    entries.sort_by(|left, right| {
        left.frame_key
            .cmp(&right.frame_key)
            .then_with(|| left.region.y.cmp(&right.region.y))
            .then_with(|| left.region.x.cmp(&right.region.x))
            .then_with(|| left.region.width.cmp(&right.region.width))
            .then_with(|| left.region.height.cmp(&right.region.height))
            .then_with(|| left.text.cmp(&right.text))
    });
    Ok(entries)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct UnitSpec {
    pub task_kind: TaskKind,
    pub asset_id: String,
    pub version_id: String,
    pub frame_key: String,
    pub input_digest: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub model_version: Option<String>,
    pub provider_pinned: bool,
}

pub(super) struct ScopeAsset {
    pub(super) asset: AssetRow,
    pub(super) version: VersionRow,
}

pub(super) fn load_active_asset_version(
    conn: &Connection,
    asset_id: &str,
) -> Result<Option<ScopeAsset>, ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(None);
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active {
        return Ok(None);
    }
    let Some(version_id) = asset.current_version_id.clone() else {
        return Ok(None);
    };
    let Some(version) = assets::load_version(conn, &version_id)? else {
        return Ok(None);
    };
    Ok(Some(ScopeAsset { asset, version }))
}

pub(crate) fn applicable_frames(version: &VersionRow) -> Vec<shiori_api::FrameView> {
    let mut seen = Vec::new();
    let mut frames = Vec::new();
    for frame in &version.frame_map.frames {
        if frame.empty {
            continue;
        }
        if seen.contains(&frame.key) {
            continue;
        }
        seen.push(frame.key.clone());
        frames.push(frame.clone());
    }
    frames
}

pub(super) fn asset_unit_specs(
    conn: &Connection,
    task: TaskKind,
    asset: &AssetRow,
    version: &VersionRow,
    provider: &EffectiveProvider,
) -> Result<Vec<UnitSpec>, ApiError> {
    let identity = provider.identity();
    let provider_fields = if provider.provider().is_some() {
        (
            Some(identity.0.clone()),
            Some(identity.1.clone()),
            Some(identity.2.clone()),
        )
    } else {
        (None, None, None)
    };
    let provider_pinned = provider.pinned;
    match task {
        TaskKind::SemanticAnalysis => {
            let plan = semantic_plan(version)?;
            Ok(plan
                .segments
                .into_iter()
                .map(|segment| UnitSpec {
                    task_kind: task,
                    asset_id: asset.asset_id.clone(),
                    version_id: version.version_id.clone(),
                    frame_key: segment.key,
                    input_digest: segment.input_digest,
                    provider_id: provider_fields.0.clone(),
                    model: provider_fields.1.clone(),
                    model_version: provider_fields.2.clone(),
                    provider_pinned,
                })
                .collect())
        }
        TaskKind::TextEmbedding => {
            let digest = text_digest_for(conn, asset, version)?;
            Ok(vec![UnitSpec {
                task_kind: task,
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                frame_key: String::new(),
                input_digest: digest,
                provider_id: provider_fields.0,
                model: provider_fields.1,
                model_version: provider_fields.2,
                provider_pinned,
            }])
        }
        TaskKind::VisualEmbedding | TaskKind::Ocr => {
            let mut specs = Vec::new();
            if asset.asset_class == AssetClass::TimedMedia {
                for timed in applicable_timed_frames(conn, &version.version_id)? {
                    let digest = timed_frame_digest_for(
                        &version.version_id,
                        &timed.track,
                        &timed.frame,
                        &identity,
                    );
                    specs.push(UnitSpec {
                        task_kind: task,
                        asset_id: asset.asset_id.clone(),
                        version_id: version.version_id.clone(),
                        frame_key: timed.analysis_key(),
                        input_digest: digest,
                        provider_id: provider_fields.0.clone(),
                        model: provider_fields.1.clone(),
                        model_version: provider_fields.2.clone(),
                        provider_pinned,
                    });
                }
                return Ok(specs);
            }
            for frame in applicable_frames(version) {
                let digest = if task == TaskKind::Ocr {
                    ocr_digest_for(version, &frame, &identity)?
                } else {
                    visual_digest_for(version, &frame, &identity)?
                };
                specs.push(UnitSpec {
                    task_kind: task,
                    asset_id: asset.asset_id.clone(),
                    version_id: version.version_id.clone(),
                    frame_key: frame.key.clone(),
                    input_digest: digest,
                    provider_id: provider_fields.0.clone(),
                    model: provider_fields.1.clone(),
                    model_version: provider_fields.2.clone(),
                    provider_pinned,
                });
            }
            Ok(specs)
        }
        TaskKind::Transcription => {
            let mut specs = Vec::new();
            for segment in transcription_segments(conn, version)? {
                let digest = transcription_digest_for(
                    version,
                    &segment.track,
                    segment.start_ms,
                    segment.end_ms,
                    &identity,
                );
                specs.push(UnitSpec {
                    task_kind: task,
                    asset_id: asset.asset_id.clone(),
                    version_id: version.version_id.clone(),
                    frame_key: segment.key.clone(),
                    input_digest: digest,
                    provider_id: provider_fields.0.clone(),
                    model: provider_fields.1.clone(),
                    model_version: provider_fields.2.clone(),
                    provider_pinned,
                });
            }
            Ok(specs)
        }
        TaskKind::QueryEmbedding | TaskKind::MultimodalRerank | TaskKind::Unknown => Ok(Vec::new()),
    }
}

pub(super) fn result_is_valid(
    conn: &Connection,
    spec: &UnitSpec,
    provider: &ProviderRow,
) -> Result<bool, ApiError> {
    let identity = (
        provider.provider_id.clone(),
        provider.model.clone(),
        provider.version.clone(),
    );
    result_is_valid_identity(conn, spec, &identity)
}

pub(crate) fn result_is_valid_identity(
    conn: &Connection,
    spec: &UnitSpec,
    identity: &ProviderIdentity,
) -> Result<bool, ApiError> {
    let frame_key = spec.frame_key.as_str();
    let exists: Option<i64> = if matches!(
        spec.task_kind,
        TaskKind::SemanticAnalysis | TaskKind::Ocr | TaskKind::Transcription
    ) {
        crate::storage::db::map_db(
            "result validity",
            conn.query_row(
                "SELECT 1 FROM analysis_results
                 WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3
                   AND frame_key = ?4 AND input_digest = ?5
                   AND provider_id = ?6 AND model = ?7 AND model_version = ?8
                 LIMIT 1",
                params![
                    spec.task_kind.as_str(),
                    spec.asset_id,
                    spec.version_id,
                    frame_key,
                    spec.input_digest,
                    identity.0,
                    identity.1,
                    identity.2
                ],
                |row| row.get(0),
            )
            .optional(),
        )?
    } else {
        crate::storage::db::map_db(
            "vector result validity",
            conn.query_row(
                "SELECT 1 FROM analysis_vectors
                 WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3
                   AND frame_key = ?4 AND input_digest = ?5
                   AND provider_id = ?6 AND model = ?7 AND model_version = ?8
                 LIMIT 1",
                params![
                    spec.task_kind.as_str(),
                    spec.asset_id,
                    spec.version_id,
                    frame_key,
                    spec.input_digest,
                    identity.0,
                    identity.1,
                    identity.2
                ],
                |row| row.get(0),
            )
            .optional(),
        )?
    };
    Ok(exists.is_some())
}
