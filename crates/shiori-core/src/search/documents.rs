//! Derived `search_documents` rows: construction from authority and maintenance (outbox consumer / rebuild).

use std::collections::HashSet;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{ApiError, LifecycleState, MetadataFields};

use super::lexical::normalize_text;
use super::snapshot::{AliasGroup, LexicalDoc, primary_filename};
use crate::analysis;
use crate::assets;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

pub(super) struct IndexedSearchDoc {
    pub(super) version_id: String,
    pub(super) metadata_revision: u64,
    pub(super) doc: LexicalDoc,
    pub(super) aliases_json: String,
    pub(super) semantic_json: String,
    pub(super) ocr_json: String,
    pub(super) content_json: String,
}

pub(super) fn canonical_json_opt(raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .map(|value| crate::storage::store::canonical_json(&value))
        .unwrap_or_else(|_| raw.to_string())
}

fn canonical_list_json<T: serde::Serialize>(items: &[T]) -> String {
    serde_json::to_value(items)
        .map(|value| crate::storage::store::canonical_json(&value))
        .unwrap_or_else(|_| "[]".to_string())
}

pub(super) fn load_alias_groups(conn: &Connection) -> Result<Vec<AliasGroup>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "controlled terms prepare",
        conn.prepare("SELECT canonical, aliases_json FROM controlled_terms ORDER BY canonical ASC"),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("controlled terms query", rows)?;
    let mut groups = Vec::with_capacity(rows.len());
    for (canonical, aliases_json) in rows {
        let aliases: Vec<String> = serde_json::from_str(&aliases_json).map_err(|error| {
            crate::storage::db::internal_error("controlled terms decode", error)
        })?;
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

pub(super) fn build_lexical_doc(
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
        semantic_summary: String::new(),
        semantic_description: String::new(),
        semantic_tags: Vec::new(),
        semantic_scenes: Vec::new(),
        ocr: Vec::new(),
        content: Vec::new(),
    }
}

pub(super) fn apply_ocr_to_doc(mut doc: LexicalDoc, ocr: &[analysis::OcrTextEntry]) -> LexicalDoc {
    doc.ocr = ocr.to_vec();
    doc
}

pub(super) fn ocr_doc_json(entries: &[analysis::OcrTextEntry]) -> Result<String, ApiError> {
    let payload: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let mut object = json!({
                "frame_key": entry.frame_key,
                "region": entry.region,
                "text": entry.text,
            });
            if let Some(track_id) = &entry.track_id
                && let Some(target) = object.as_object_mut()
            {
                target.insert("track_id".to_string(), json!(track_id));
            }
            if let Some(confidence) = entry.confidence
                && let Some(target) = object.as_object_mut()
            {
                target.insert("confidence".to_string(), json!(confidence));
            }
            object
        })
        .collect();
    Ok(crate::storage::store::canonical_json(&Value::Array(
        payload,
    )))
}

pub(super) fn apply_semantic_to_doc(
    mut doc: LexicalDoc,
    semantic: Option<&analysis::SemanticEvidence>,
) -> LexicalDoc {
    if let Some(evidence) = semantic {
        let value = &evidence.suggestion;
        doc.semantic_summary = value
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        doc.semantic_description = value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        doc.semantic_tags = value
            .get("tags")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        doc.semantic_scenes = value
            .get("applicable_scenes")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
    }
    doc
}

pub(super) fn semantic_doc_json(
    semantic: Option<&analysis::SemanticEvidence>,
) -> Result<String, ApiError> {
    let Some(evidence) = semantic else {
        return Ok("{}".to_string());
    };
    let value = &evidence.suggestion;
    let payload = json!({
        "input_digest": evidence.input_digest,
        "provider_id": evidence.provider_id,
        "model": evidence.model,
        "model_version": evidence.model_version,
        "summary": value.get("summary").cloned().unwrap_or(Value::Null),
        "description": value.get("description").cloned().unwrap_or(Value::Null),
        "tags": value.get("tags").cloned().unwrap_or_else(|| json!([])),
        "applicable_scenes": value.get("applicable_scenes").cloned().unwrap_or_else(|| json!([])),
    });
    Ok(crate::storage::store::canonical_json(&payload))
}

// ---------------------------------------------------------------------------
// Derived search_documents maintenance (outbox consumer / rebuild)
// ---------------------------------------------------------------------------
fn delete_search_document(conn: &Connection, asset_id: &str) -> Result<(), ApiError> {
    crate::storage::db::map_db(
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
    let semantic = analysis::current_semantic_evidence(conn, asset_id, &version)?;
    let semantic_json = semantic_doc_json(semantic.as_ref())?;
    let ocr_entries = analysis::current_ocr_entries(conn, asset_id, &version)?;
    let ocr_json = ocr_doc_json(&ocr_entries)?;
    let content_json = crate::content::content_doc_json(conn, &version_id)?;
    let tags_json = serde_json::to_string(&doc.tags)
        .map_err(|error| crate::storage::db::internal_error("search tags encode", error))?;
    let aliases_json = serde_json::to_string(&doc.aliases)
        .map_err(|error| crate::storage::db::internal_error("search aliases encode", error))?;
    crate::storage::db::map_db(
        "search document upsert",
        conn.execute(
            "INSERT INTO search_documents(
                asset_id, version_id, metadata_revision, filename, title, summary,
                description, tags_json, aliases_json, indexed_at, semantic_json, ocr_json,
                content_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(asset_id) DO UPDATE SET
                version_id = excluded.version_id,
                metadata_revision = excluded.metadata_revision,
                filename = excluded.filename,
                title = excluded.title,
                summary = excluded.summary,
                description = excluded.description,
                tags_json = excluded.tags_json,
                aliases_json = excluded.aliases_json,
                indexed_at = excluded.indexed_at,
                semantic_json = excluded.semantic_json,
                ocr_json = excluded.ocr_json,
                content_json = excluded.content_json",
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
                semantic_json,
                ocr_json,
                content_json,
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

fn search_index_counts_stale(conn: &Connection) -> Result<bool, ApiError> {
    let active: i64 = crate::storage::db::map_db(
        "search index active count",
        conn.query_row(
            "SELECT COUNT(*) FROM assets
             WHERE lifecycle = 'active' AND current_version_id IS NOT NULL",
            [],
            |row| row.get(0),
        ),
    )?;
    let documents: i64 = crate::storage::db::map_db(
        "search index document count",
        conn.query_row("SELECT COUNT(*) FROM search_documents", [], |row| {
            row.get(0)
        }),
    )?;
    let fresh: i64 = crate::storage::db::map_db(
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

/// Expensive comparison of stored documents against authoritative metadata,
/// controlled-term aliases, semantic evidence, OCR and content units. Version
/// and metadata revision alone miss alias and semantic drift: a controlled-term
/// update or settled semantic suggestion changes the derived document without
/// touching authority, and schema v9 documents can carry stale aliases and
/// semantic_json='{}'.
#[allow(clippy::type_complexity)]
fn search_index_drifted(conn: &Connection) -> Result<bool, ApiError> {
    let groups = load_alias_groups(conn)?;
    let stored: Vec<(
        String,
        String,
        i64,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    )> = {
        let mut statement = crate::storage::db::map_db(
            "search index drift documents prepare",
            conn.prepare(
                "SELECT asset_id, version_id, metadata_revision, filename, title, summary,
                        description, tags_json, aliases_json, semantic_json, ocr_json, content_json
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
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("search index drift documents", rows)?
    };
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
        semantic_json,
        ocr_json,
        content_json,
    ) in stored
    {
        let Some(asset) = assets::load_asset(conn, &asset_id)? else {
            return Ok(true);
        };
        if asset.lifecycle != LifecycleState::Active
            || asset.current_version_id.as_deref() != Some(version_id.as_str())
        {
            return Ok(true);
        }
        let Some(version) = assets::load_version(conn, &version_id)? else {
            return Ok(true);
        };
        let expected_doc = build_lexical_doc(primary_filename(&version), &asset.metadata, &groups);
        let semantic = analysis::current_semantic_evidence(conn, &asset_id, &version)?;
        let expected_semantic_json = semantic_doc_json(semantic.as_ref())?;
        let ocr_entries = analysis::current_ocr_entries(conn, &asset_id, &version)?;
        let expected_ocr_json = ocr_doc_json(&ocr_entries)?;
        let expected_content_json = crate::content::content_doc_json(conn, &version_id)?;
        let drift = metadata_revision.max(0) as u64 != asset.metadata_revision
            || filename != expected_doc.filename
            || title != expected_doc.title
            || summary != expected_doc.summary
            || description != expected_doc.description
            || canonical_json_opt(&tags_json) != canonical_list_json(&expected_doc.tags)
            || canonical_json_opt(&aliases_json) != canonical_list_json(&expected_doc.aliases)
            || canonical_json_opt(&semantic_json) != canonical_json_opt(&expected_semantic_json)
            || canonical_json_opt(&ocr_json) != canonical_json_opt(&expected_ocr_json)
            || canonical_json_opt(&content_json) != canonical_json_opt(&expected_content_json);
        if drift {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Rebuilds the derived lexical index from authoritative rows if it is
/// missing, stale, flagged, or has rows for non-active assets. This lightweight
/// variant checks counts only; the worker runs the expensive drift comparison
/// periodically. A no-op while derived processing is paused.
pub fn reconcile_search_index(state: &CoreState) -> Result<bool, ApiError> {
    reconcile_search_index_with_drift(state, false)
}

/// Like [`reconcile_search_index`], and also compares every stored document
/// against current aliases, semantic evidence, OCR and content units.
pub(crate) fn reconcile_search_index_full(state: &CoreState) -> Result<bool, ApiError> {
    reconcile_search_index_with_drift(state, true)
}

fn reconcile_search_index_with_drift(
    state: &CoreState,
    check_drift: bool,
) -> Result<bool, ApiError> {
    {
        let conn = state.db.lock();
        if crate::jobs::derived::derived_paused_conn(&conn)? {
            return Ok(false);
        }
        let flagged = crate::storage::store::get_setting(&conn, "search_documents_reconcile")?
            .map(|value| value == "true")
            .unwrap_or(false);
        if !flagged && !check_drift && !search_index_counts_stale(&conn)? {
            return Ok(false);
        }
    }
    // Restore and derived cleanup clear content profiles/units; repair them
    // outside any database lock before synthesizing search documents.
    crate::content::repair_missing_content(state)?;
    let mut conn = state.db.lock();
    if crate::jobs::derived::derived_paused_conn(&conn)? {
        return Ok(false);
    }
    let flagged = crate::storage::store::get_setting(&conn, "search_documents_reconcile")?
        .map(|value| value == "true")
        .unwrap_or(false);
    if !flagged
        && !search_index_counts_stale(&conn)?
        && !(check_drift && search_index_drifted(&conn)?)
    {
        return Ok(false);
    }
    let groups = load_alias_groups(&conn)?;
    let now_text = now_rfc3339();
    let tx = crate::storage::db::map_db("search index rebuild begin", conn.transaction())?;
    crate::storage::db::map_db(
        "search index clear",
        tx.execute("DELETE FROM search_documents", []),
    )?;
    let asset_ids: Vec<String> = {
        let mut statement = crate::storage::db::map_db(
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
        crate::storage::db::map_db("search index rebuild ids", rows)?
    };
    for asset_id in asset_ids {
        upsert_search_document_from_authority(&tx, &asset_id, &groups, &now_text)?;
    }
    crate::storage::store::set_setting(&tx, "search_documents_reconcile", "false")?;
    crate::storage::store::bump_index_generation(&tx)?;
    crate::storage::db::map_db("search index rebuild commit", tx.commit())?;
    Ok(true)
}

/// Convenience helper for tests/other modules: current generation value.
#[allow(dead_code)]
pub fn current_index_generation(conn: &Connection) -> Result<u64, ApiError> {
    Ok(
        crate::storage::store::get_setting(conn, "index_generation")?
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0),
    )
}
