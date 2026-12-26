//! Trash and retention-purge simulations used for previews and thresholds.

use std::collections::BTreeMap;

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use shiori_api::{ApiError, LifecycleState};

use super::not_found;
use crate::assets::{self};

// ---------------------------------------------------------------------------
// Trash simulation used by approval preview and threshold checks
// ---------------------------------------------------------------------------
pub(crate) struct TrashSimulation {
    pub planned_changes: u32,
    pub preview_snapshot: Value,
}

/// Simulates `assets.trash` over the request order without writing: duplicate
/// entries, stale expected versions and failed preconditions do not count.
pub(crate) fn simulate_trash(
    conn: &Connection,
    items: &[(String, Option<String>, bool)],
) -> Result<TrashSimulation, ApiError> {
    let mut states: BTreeMap<String, Option<(LifecycleState, Option<String>)>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for (asset_id, _, _) in items {
        if !states.contains_key(asset_id) {
            order.push(asset_id.clone());
            let loaded = assets::load_asset(conn, asset_id)?
                .map(|asset| (asset.lifecycle, asset.current_version_id));
            states.insert(asset_id.clone(), loaded);
        }
    }
    let initial_states = states.clone();
    let mut planned_changes = 0u32;
    for (asset_id, expected_version, placement_ok) in items {
        if !placement_ok {
            continue;
        }
        let Some(entry) = states.get_mut(asset_id) else {
            continue;
        };
        let Some((lifecycle, current_version_id)) = entry else {
            continue;
        };
        if *lifecycle == LifecycleState::Purged {
            continue;
        }
        if let Some(expected) = expected_version
            && expected.as_str() != current_version_id.as_deref().unwrap_or("")
        {
            continue;
        }
        if *lifecycle == LifecycleState::Active {
            *lifecycle = LifecycleState::Trashed;
            planned_changes += 1;
        }
    }
    let preview_items: Vec<Value> = order
        .iter()
        .filter_map(|asset_id| {
            let state = initial_states.get(asset_id)?;
            let (lifecycle, current_version_id) = match state {
                Some((lifecycle, version)) => (*lifecycle, version.clone()),
                None => {
                    return Some(json!({
                        "asset_id": asset_id,
                        "state": "missing",
                    }));
                }
            };
            let state_text = match lifecycle {
                LifecycleState::Active => "active",
                LifecycleState::Trashed => "trashed",
                LifecycleState::Purged => "purged",
            };
            let mut object = Map::new();
            object.insert("asset_id".to_string(), Value::String(asset_id.clone()));
            object.insert("state".to_string(), Value::String(state_text.to_string()));
            if let Some(version) = current_version_id {
                object.insert("current_version_id".to_string(), Value::String(version));
            }
            Some(Value::Object(object))
        })
        .collect();
    Ok(TrashSimulation {
        planned_changes,
        preview_snapshot: json!({
            "planned_changes": planned_changes,
            "items": preview_items,
        }),
    })
}

pub(crate) fn simulate_trash_normalized(
    conn: &Connection,
    normalized_params: &Value,
) -> Result<TrashSimulation, ApiError> {
    let mut items = Vec::new();
    for raw in normalized_params
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let Some(object) = raw.as_object() else {
            continue;
        };
        let Some(asset_id) = object.get("asset_id").and_then(Value::as_str) else {
            continue;
        };
        let expected = object
            .get("expected_version")
            .and_then(Value::as_str)
            .map(str::to_string);
        items.push((asset_id.to_string(), expected, true));
    }
    simulate_trash(conn, &items)
}

// ---------------------------------------------------------------------------
// Retention purge preview
// ---------------------------------------------------------------------------
pub(crate) fn retention_purge_preview_items(
    conn: &Connection,
    items: &[(String, Option<String>)],
    strict: bool,
) -> Result<(Vec<Value>, Option<ApiError>), ApiError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut order: Vec<(String, Option<String>)> = Vec::new();
    for (asset_id, expected_version) in items {
        match assets::load_asset(conn, asset_id)? {
            None => {
                if strict {
                    return Ok((Vec::new(), Some(not_found())));
                }
            }
            Some(asset) => {
                if asset.lifecycle == LifecycleState::Purged && strict {
                    return Ok((
                        Vec::new(),
                        Some(not_found().with_detail("reason", "asset_purged")),
                    ));
                }
                if strict
                    && let Some(expected) = expected_version
                    && expected.as_str() != asset.current_version_id.as_deref().unwrap_or("")
                {
                    let error = assets::stale_version_error(
                        conn,
                        &asset.asset_id,
                        asset.current_version_id.as_deref().unwrap_or(""),
                    );
                    return Ok((Vec::new(), Some(error)));
                }
            }
        }
        if seen.insert(asset_id.clone()) {
            order.push((asset_id.clone(), expected_version.clone()));
        }
    }
    let mut preview = Vec::with_capacity(order.len());
    for (asset_id, _) in order {
        let Some(asset) = assets::load_asset(conn, &asset_id)? else {
            preview.push(json!({ "asset_id": asset_id, "lifecycle": "missing" }));
            continue;
        };
        let lifecycle = if asset.lifecycle == LifecycleState::Purged {
            "purged"
        } else {
            assets::lifecycle_as_str(asset.lifecycle)
        };
        let mut object = Map::new();
        object.insert("asset_id".to_string(), Value::String(asset_id));
        object.insert(
            "lifecycle".to_string(),
            Value::String(lifecycle.to_string()),
        );
        if let Some(version) = asset.current_version_id {
            object.insert("current_version_id".to_string(), Value::String(version));
        }
        preview.push(Value::Object(object));
    }
    Ok((preview, None))
}
