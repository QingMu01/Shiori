//! Hooks that enqueue analysis units when versions, media indexes or metadata change.

use rusqlite::Connection;
use shiori_api::{AnalysisTrigger, ApiError, AssetClass, TaskKind};

use super::index_head::{EffectiveProvider, ProviderState, resolve_effective_provider};
use super::mark_analysis_dirty;
use super::policy::{load_policy, task_kind_order};
use super::unit_queue::{matching_inflight_unit, upsert_queued_for_spec};
use super::units::{UnitSpec, asset_unit_specs};
use crate::assets::{self, AssetRow, VersionRow};

// ---------------------------------------------------------------------------
// Auto-trigger hooks (called inside authoritative write transactions)
// ---------------------------------------------------------------------------
fn auto_provider_ready(
    conn: &Connection,
    task: TaskKind,
) -> Result<Option<EffectiveProvider>, ApiError> {
    let policy = load_policy(conn, task)?;
    if !policy.enabled || policy.trigger != AnalysisTrigger::Auto {
        return Ok(None);
    }
    let provider = resolve_effective_provider(conn, task)?;
    if provider.state != ProviderState::Ready || provider.provider().is_none() {
        return Ok(None);
    }
    let local = provider.is_local(task);
    if !local && !policy.outbound_authorized {
        return Ok(None);
    }
    Ok(Some(provider))
}

fn enqueue_auto_spec_tx(
    conn: &Connection,
    spec: &UnitSpec,
    now_text: &str,
) -> Result<(), ApiError> {
    if matching_inflight_unit(conn, spec)?.is_some() {
        return Ok(());
    }
    upsert_queued_for_spec(conn, spec, "auto", None, None, now_text)?;
    Ok(())
}

pub(super) fn enqueue_auto_task_tx(
    conn: &Connection,
    task: TaskKind,
    asset: &AssetRow,
    version: &VersionRow,
    now_text: &str,
) -> Result<(), ApiError> {
    let Some(provider) = auto_provider_ready(conn, task)? else {
        return Ok(());
    };
    let specs = asset_unit_specs(conn, task, asset, version, &provider)?;
    for spec in specs {
        enqueue_auto_spec_tx(conn, &spec, now_text)?;
    }
    Ok(())
}

/// Enqueues `auto` units for all tasks when a new version is committed.
pub(crate) fn on_version_created_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    mark_analysis_dirty();
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(());
    };
    let Some(version) = assets::load_version(conn, version_id)? else {
        return Ok(());
    };
    if asset.asset_class == AssetClass::TimedMedia {
        crate::timed::media_index::enqueue_after_version_created_tx(
            conn, asset_id, version_id, now_text,
        )?;
    }
    for task in task_kind_order() {
        enqueue_auto_task_tx(conn, task, &asset, &version, now_text)?;
    }
    Ok(())
}

/// Re-evaluates auto frame analysis after a media index job publishes the
/// sampled storyboard/OCR frame roles for a timed-media version.
pub(crate) fn on_media_index_ready_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    mark_analysis_dirty();
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(());
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active
        || asset.current_version_id.as_deref() != Some(version_id)
    {
        return Ok(());
    }
    let Some(version) = assets::load_version(conn, version_id)? else {
        return Ok(());
    };
    for task in [TaskKind::VisualEmbedding, TaskKind::Ocr] {
        enqueue_auto_task_tx(conn, task, &asset, &version, now_text)?;
    }
    Ok(())
}

/// Enqueues auto text-embedding work when authoritative metadata changes.
pub(crate) fn on_metadata_updated_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    mark_analysis_dirty();
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(());
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active {
        return Ok(());
    }
    let Some(version) = assets::load_version(conn, version_id)? else {
        return Ok(());
    };
    enqueue_auto_task_tx(conn, TaskKind::TextEmbedding, &asset, &version, now_text)
}
