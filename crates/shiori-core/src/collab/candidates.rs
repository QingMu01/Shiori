//! Session-scoped ordered candidate sets and their resolution/preview/write
//! paths (design §8.4, contract §8.47–§8.49).
//!
//! Candidate items pin the captured version, frame/sequence reference and
//! metadata revision. Every read re-resolves the current catalog so version
//! changes, trashing and missing references surface as explicit states and
//! hints. Writes go through the same metadata transaction path as
//! `assets.update_metadata`, never bypassing field policy or approval checks.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, CandidateDeleteResult, CandidateItemState, CandidateItemView, CandidateSetListResult,
    CandidateSetOwnerKind, CandidateSetSummary, CandidateSetView,
    CandidateUpdateMetadataItemResult, CandidateUpdateMetadataResult, CandidateUpdateMode,
    CandidatesCreateParams, CandidatesDeleteParams, CandidatesGetParams, CandidatesListParams,
    CandidatesPreviewParams, CandidatesPreviewResult, CandidatesUpdateParams, ErrorCode,
    IDEMPOTENCY_RETENTION_SECONDS, LifecycleState, MetadataUpdateMode, PrincipalKind, PrincipalRef,
    UpdateMetadataItemStatus,
};
use shiori_api::{
    DEFAULT_CANDIDATE_CAPACITY, DEFAULT_CANDIDATE_TTL_SECONDS, MAX_CANDIDATE_CAPACITY,
    MAX_CANDIDATE_NAME_CHARS, MAX_CANDIDATE_SETS_PER_OWNER, MAX_CANDIDATE_TTL_SECONDS,
    MIN_CANDIDATE_CAPACITY, MIN_CANDIDATE_TTL_SECONDS,
};

use crate::assets::{self, AssetRow};
use crate::preview::PreviewRequest;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{format_epoch, now_epoch, now_rfc3339};

pub(crate) struct CandidateSetRow {
    candidate_set_id: String,
    owner_kind: CandidateSetOwnerKind,
    owner_session_id: Option<String>,
    owner_principal: PrincipalRef,
    name: Option<String>,
    revision: u64,
    capacity: u32,
    created_at: String,
    updated_at: String,
    expires_at: String,
    expires_epoch: i64,
}

pub(crate) struct CandidateItemRow {
    pub(crate) index: u32,
    pub(crate) item_id: String,
    pub(crate) asset_id: String,
    pub(crate) version_id: String,
    pub(crate) sequence_name: Option<String>,
    pub(crate) frame_key: Option<String>,
    pub(crate) metadata_revision: u64,
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn not_found_reason(reason: &str) -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found").with_detail("reason", reason)
}

#[allow(clippy::type_complexity)]
fn load_set_row_full(conn: &Connection, id: &str) -> Result<Option<CandidateSetRow>, ApiError> {
    let row: Option<(
        String,
        String,
        Option<String>,
        String,
        String,
        Option<String>,
        i64,
        i64,
        String,
        String,
        String,
        i64,
    )> = crate::storage::db::map_db(
        "candidate set lookup",
        conn.query_row(
            "SELECT candidate_set_id, owner_kind, owner_session_id, owner_principal_kind,
                    owner_principal_id, name, revision, capacity, created_at, updated_at,
                    expires_at, expires_epoch
             FROM candidate_sets WHERE candidate_set_id = ?1",
            params![id],
            |row| {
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
            },
        )
        .optional(),
    )?;
    let Some((
        candidate_set_id,
        owner_kind_text,
        owner_session_id,
        owner_principal_kind,
        owner_principal_id,
        name,
        revision,
        capacity,
        created_at,
        updated_at,
        expires_at,
        expires_epoch,
    )) = row
    else {
        return Ok(None);
    };
    let owner_kind = match owner_kind_text.as_str() {
        "session" => CandidateSetOwnerKind::Session,
        "admin" => CandidateSetOwnerKind::Admin,
        _ => {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "invalid candidate owner kind",
            ));
        }
    };
    let principal_kind = match owner_principal_kind.as_str() {
        "ai" => PrincipalKind::Ai,
        "human" => PrincipalKind::Human,
        _ => {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "invalid candidate owner principal",
            ));
        }
    };
    Ok(Some(CandidateSetRow {
        candidate_set_id,
        owner_kind,
        owner_session_id,
        owner_principal: PrincipalRef {
            kind: principal_kind,
            id: owner_principal_id,
            display_name: None,
        },
        name,
        revision: revision.max(0) as u64,
        capacity: capacity.max(0) as u32,
        created_at,
        updated_at,
        expires_at,
        expires_epoch,
    }))
}

fn load_items(conn: &Connection, set_id: &str) -> Result<Vec<CandidateItemRow>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "candidate items prepare",
        conn.prepare(
            "SELECT item_index, item_id, asset_id, version_id, sequence_name, frame_key,
                    metadata_revision
             FROM candidate_items WHERE candidate_set_id = ?1 ORDER BY item_index ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![set_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("candidate items query", rows)?;
    Ok(rows
        .into_iter()
        .map(
            |(
                index,
                item_id,
                asset_id,
                version_id,
                sequence_name,
                frame_key,
                metadata_revision,
            )| {
                CandidateItemRow {
                    index: index.max(0) as u32,
                    item_id,
                    asset_id,
                    version_id,
                    sequence_name,
                    frame_key,
                    metadata_revision: metadata_revision.max(0) as u64,
                }
            },
        )
        .collect())
}

fn purge_expired_sets(conn: &Connection, now: i64) -> Result<u64, ApiError> {
    let removed = crate::storage::db::map_db(
        "candidate sets purge expired",
        conn.execute(
            "DELETE FROM candidate_sets WHERE expires_epoch <= ?1",
            params![now],
        ),
    )?;
    Ok(removed as u64)
}

fn set_accessible(auth: &AuthContext, row: &CandidateSetRow) -> bool {
    if auth.is_admin() {
        return true;
    }
    row.owner_kind == CandidateSetOwnerKind::Session
        && auth.session().is_some_and(|session| {
            row.owner_session_id.as_deref() == Some(session.session_id.as_str())
        })
}

/// Loads a set the caller may access, lazily deleting expired rows. Other
/// sessions see the same `not_found` as an unknown id.
pub(crate) fn load_accessible_set(
    conn: &Connection,
    auth: &AuthContext,
    id: &str,
    now: i64,
) -> Result<CandidateSetRow, ApiError> {
    let Some(row) = load_set_row_full(conn, id)? else {
        return Err(not_found_reason("candidate_set_not_found"));
    };
    if !set_accessible(auth, &row) {
        return Err(not_found_reason("candidate_set_not_found"));
    }
    if row.expires_epoch <= now {
        crate::storage::db::map_db(
            "candidate set expire",
            conn.execute(
                "DELETE FROM candidate_sets WHERE candidate_set_id = ?1",
                params![id],
            ),
        )?;
        return Err(not_found_reason("candidate_set_expired"));
    }
    Ok(row)
}

fn parse_name(raw: Option<&String>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid("name must not be empty", "name", "invalid_value"));
    }
    if trimmed.chars().count() > MAX_CANDIDATE_NAME_CHARS {
        return Err(invalid(
            format!("name must be at most {MAX_CANDIDATE_NAME_CHARS} characters"),
            "name",
            "too_long",
        ));
    }
    Ok(Some(trimmed.to_string()))
}

fn validate_capacity(raw: Option<u32>) -> Result<u32, ApiError> {
    let value = raw.unwrap_or(DEFAULT_CANDIDATE_CAPACITY);
    if !(MIN_CANDIDATE_CAPACITY..=MAX_CANDIDATE_CAPACITY).contains(&value) {
        return Err(invalid(
            format!(
                "capacity must be between {MIN_CANDIDATE_CAPACITY} and {MAX_CANDIDATE_CAPACITY}"
            ),
            "capacity",
            "out_of_range",
        )
        .with_detail("min", MIN_CANDIDATE_CAPACITY)
        .with_detail("max", MAX_CANDIDATE_CAPACITY));
    }
    Ok(value)
}

fn validate_ttl(raw: Option<u64>) -> Result<u64, ApiError> {
    let value = raw.unwrap_or(DEFAULT_CANDIDATE_TTL_SECONDS);
    if !(MIN_CANDIDATE_TTL_SECONDS..=MAX_CANDIDATE_TTL_SECONDS).contains(&value) {
        return Err(invalid(
            format!(
                "ttl_seconds must be between {MIN_CANDIDATE_TTL_SECONDS} and {MAX_CANDIDATE_TTL_SECONDS}"
            ),
            "ttl_seconds",
            "out_of_range",
        )
        .with_detail("min", MIN_CANDIDATE_TTL_SECONDS)
        .with_detail("max", MAX_CANDIDATE_TTL_SECONDS));
    }
    Ok(value)
}

fn principal_kind_str(kind: PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Ai => "ai",
        PrincipalKind::Human => "human",
    }
}

struct CapturedItem {
    item_id: String,
    asset_id: String,
    version_id: String,
    sequence_name: Option<String>,
    frame_key: Option<String>,
    metadata_revision: u64,
    added_at: String,
}

/// Validates and captures candidate references against the current catalog.
fn capture_items(
    conn: &Connection,
    scope: &crate::access::AccessScope,
    raw_items: &[shiori_api::CandidateRefInput],
    capacity: u32,
    now_text: &str,
) -> Result<Vec<CapturedItem>, ApiError> {
    if raw_items.len() > capacity as usize {
        return Err(invalid(
            format!("candidate items exceed capacity {capacity}"),
            "items",
            "capacity_exceeded",
        )
        .with_detail("capacity", capacity)
        .with_detail("count", raw_items.len() as u64));
    }
    let mut captured = Vec::with_capacity(raw_items.len());
    let mut seen: std::collections::HashSet<(String, String, Option<String>, Option<String>)> =
        std::collections::HashSet::new();
    for (position, raw) in raw_items.iter().enumerate() {
        let item_fail = |reason: &str, message: String| {
            invalid(message, "items", reason)
                .with_detail("item_index", position as u64)
                .with_detail("asset_id", raw.asset_id.clone())
        };
        if raw.asset_id.is_empty() {
            return Err(item_fail(
                "invalid_value",
                "asset_id must not be empty".to_string(),
            ));
        }
        if raw.version_id.as_deref().is_some_and(str::is_empty) {
            return Err(item_fail(
                "invalid_value",
                "version_id must not be empty".to_string(),
            ));
        }
        if raw.sequence_name.as_deref().is_some_and(str::is_empty) {
            return Err(item_fail(
                "invalid_value",
                "sequence_name must not be empty".to_string(),
            ));
        }
        if raw.frame_key.as_deref().is_some_and(str::is_empty) {
            return Err(item_fail(
                "invalid_value",
                "frame_key must not be empty".to_string(),
            ));
        }
        let Some(asset) = assets::load_asset(conn, &raw.asset_id)? else {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "asset_missing")
                .with_detail("item_index", position as u64)
                .with_detail("asset_id", raw.asset_id.clone()));
        };
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("item_index", position as u64));
        }
        match asset.lifecycle {
            LifecycleState::Purged => {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                    .with_detail("reason", "asset_purged")
                    .with_detail("item_index", position as u64)
                    .with_detail("asset_id", raw.asset_id.clone()));
            }
            LifecycleState::Trashed => {
                return Err(ApiError::new(ErrorCode::Conflict, "asset is not active")
                    .with_detail("reason", "asset_not_active")
                    .with_detail("item_index", position as u64)
                    .with_detail("asset_id", raw.asset_id.clone()));
            }
            LifecycleState::Active => {}
        }
        let version_id = match &raw.version_id {
            Some(version_id) => version_id.clone(),
            None => asset.current_version_id.clone().ok_or_else(|| {
                ApiError::new(ErrorCode::NotFound, "resource not found")
                    .with_detail("reason", "version_not_found")
                    .with_detail("item_index", position as u64)
                    .with_detail("asset_id", raw.asset_id.clone())
            })?,
        };
        let Some(version) = assets::load_version(conn, &version_id)? else {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "version_not_found")
                .with_detail("item_index", position as u64)
                .with_detail("asset_id", raw.asset_id.clone())
                .with_detail("version_id", version_id));
        };
        if version.asset_id != raw.asset_id {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "version_not_found")
                .with_detail("item_index", position as u64)
                .with_detail("asset_id", raw.asset_id.clone())
                .with_detail("version_id", version_id));
        }
        if let Some(sequence_name) = &raw.sequence_name
            && !version
                .sequences
                .iter()
                .any(|sequence| &sequence.name == sequence_name)
        {
            return Err(item_fail(
                "unknown_sequence",
                format!("sequence `{sequence_name}` does not exist in the version"),
            )
            .with_detail("sequence_name", sequence_name.clone()));
        }
        if let Some(frame_key) = &raw.frame_key
            && !version
                .frame_map
                .frames
                .iter()
                .any(|frame| &frame.key == frame_key)
        {
            return Err(item_fail(
                "unknown_frame_key",
                format!("frame `{frame_key}` does not exist in the version"),
            )
            .with_detail("frame_key", frame_key.clone()));
        }
        if let (Some(sequence_name), Some(frame_key)) = (&raw.sequence_name, &raw.frame_key)
            && let Some(sequence) = version
                .sequences
                .iter()
                .find(|sequence| &sequence.name == sequence_name)
            && !sequence.frames.iter().any(|key| key == frame_key)
        {
            return Err(item_fail(
                "frame_not_in_sequence",
                format!("frame `{frame_key}` is not part of sequence `{sequence_name}`"),
            )
            .with_detail("sequence_name", sequence_name.clone())
            .with_detail("frame_key", frame_key.clone()));
        }
        let key = (
            raw.asset_id.clone(),
            version_id.clone(),
            raw.sequence_name.clone(),
            raw.frame_key.clone(),
        );
        if !seen.insert(key) {
            return Err(item_fail(
                "duplicate_candidate_item",
                "duplicate candidate reference".to_string(),
            ));
        }
        captured.push(CapturedItem {
            item_id: uuid::Uuid::new_v4().to_string(),
            asset_id: raw.asset_id.clone(),
            version_id,
            sequence_name: raw.sequence_name.clone(),
            frame_key: raw.frame_key.clone(),
            metadata_revision: asset.metadata_revision,
            added_at: now_text.to_string(),
        });
    }
    Ok(captured)
}

fn insert_items(
    conn: &Connection,
    set_id: &str,
    items: &[CapturedItem],
    start_index: usize,
) -> Result<(), ApiError> {
    for (offset, item) in items.iter().enumerate() {
        crate::storage::db::map_db(
            "candidate item insert",
            conn.execute(
                "INSERT INTO candidate_items(
                    candidate_set_id, item_index, item_id, asset_id, version_id,
                    sequence_name, frame_key, metadata_revision, added_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    set_id,
                    (start_index + offset) as i64,
                    item.item_id,
                    item.asset_id,
                    item.version_id,
                    item.sequence_name,
                    item.frame_key,
                    item.metadata_revision as i64,
                    item.added_at,
                ],
            ),
        )?;
    }
    Ok(())
}

pub(crate) struct ResolvedCandidate {
    pub(crate) view: CandidateItemView,
    pub(crate) asset: Option<AssetRow>,
}

pub(crate) fn resolve_item(
    conn: &Connection,
    item: &CandidateItemRow,
    include_asset: bool,
    scope: &crate::access::AccessScope,
) -> Result<ResolvedCandidate, ApiError> {
    let asset = assets::load_asset(conn, &item.asset_id)?;
    let (state, state_reason, hint, current_version_id, current_metadata_revision) = match &asset {
        None => (
            CandidateItemState::Missing,
            Some("asset_missing".to_string()),
            None,
            None,
            None,
        ),
        Some(asset) if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) => (
            CandidateItemState::Unauthorized,
            Some("asset_unauthorized".to_string()),
            None,
            None,
            None,
        ),
        Some(asset) if asset.lifecycle == LifecycleState::Purged => (
            CandidateItemState::Missing,
            Some("asset_missing".to_string()),
            None,
            None,
            None,
        ),
        Some(asset) if asset.lifecycle == LifecycleState::Trashed => (
            CandidateItemState::Trashed,
            Some("asset_trashed".to_string()),
            Some("asset is in the trash; restore it before using this candidate".to_string()),
            asset.current_version_id.clone(),
            Some(asset.metadata_revision),
        ),
        Some(asset) if asset.current_version_id.as_deref() != Some(item.version_id.as_str()) => {
            let current = asset.current_version_id.clone();
            let hint = match &current {
                Some(current) => format!(
                    "asset version changed to {current}; the captured version {} remains previewable, re-add the item to follow the current version",
                    item.version_id
                ),
                None => format!(
                    "asset version changed; the captured version {} remains previewable, re-add the item to follow the current version",
                    item.version_id
                ),
            };
            (
                CandidateItemState::VersionChanged,
                Some("version_changed".to_string()),
                Some(hint),
                current,
                Some(asset.metadata_revision),
            )
        }
        Some(asset) => {
            let current = asset.current_version_id.clone();
            let revision = Some(asset.metadata_revision);
            match assets::load_version(conn, &item.version_id)? {
                None => (
                    CandidateItemState::Missing,
                    Some("version_missing".to_string()),
                    None,
                    current,
                    revision,
                ),
                Some(version) if version.asset_id != item.asset_id => (
                    CandidateItemState::Missing,
                    Some("version_missing".to_string()),
                    None,
                    current,
                    revision,
                ),
                Some(version) => {
                    if let Some(sequence_name) = &item.sequence_name
                        && !version
                            .sequences
                            .iter()
                            .any(|sequence| &sequence.name == sequence_name)
                    {
                        (
                            CandidateItemState::SequenceMissing,
                            Some("sequence_missing".to_string()),
                            Some(format!(
                                "sequence `{sequence_name}` no longer exists in the captured version"
                            )),
                            current,
                            revision,
                        )
                    } else if let Some(frame_key) = &item.frame_key
                        && !version
                            .frame_map
                            .frames
                            .iter()
                            .any(|frame| &frame.key == frame_key)
                    {
                        (
                            CandidateItemState::FrameMissing,
                            Some("frame_missing".to_string()),
                            Some(format!(
                                "frame `{frame_key}` no longer exists in the captured version"
                            )),
                            current,
                            revision,
                        )
                    } else {
                        (CandidateItemState::Valid, None, None, current, revision)
                    }
                }
            }
        }
    };
    let available = state == CandidateItemState::Valid;
    let asset_view = if include_asset
        && state != CandidateItemState::Unauthorized
        && let Some(asset) = asset.as_ref()
        && asset.lifecycle != LifecycleState::Purged
    {
        match assets::load_asset_view(conn, asset, &item.version_id) {
            Ok(mut view) => {
                if scope
                    .filter_metadata_view(
                        conn,
                        &asset.asset_id,
                        &asset.placement_path,
                        &mut view.metadata,
                    )
                    .is_ok()
                {
                    if let Some(derivation) = &view.derivation
                        && !scope
                            .can_read_asset_by_id(conn, &derivation.source_asset_id)
                            .unwrap_or(false)
                    {
                        view.derivation = None;
                    }
                    Some(view)
                } else {
                    None
                }
            }
            Err(_) => None,
        }
    } else {
        None
    };
    Ok(ResolvedCandidate {
        view: CandidateItemView {
            index: item.index,
            item_id: item.item_id.clone(),
            asset_id: item.asset_id.clone(),
            version_id: item.version_id.clone(),
            sequence_name: item.sequence_name.clone(),
            frame_key: item.frame_key.clone(),
            metadata_revision: item.metadata_revision,
            available,
            state,
            state_reason,
            current_version_id,
            current_metadata_revision,
            hint,
            asset: asset_view,
        },
        asset,
    })
}

fn build_set_view(
    conn: &Connection,
    scope: &crate::access::AccessScope,
    row: &CandidateSetRow,
    include_assets: bool,
) -> Result<CandidateSetView, ApiError> {
    let items = load_items(conn, &row.candidate_set_id)?;
    let mut views = Vec::with_capacity(items.len());
    let mut valid_count = 0u32;
    for item in &items {
        let resolved = resolve_item(conn, item, include_assets, scope)?;
        if resolved.view.state == CandidateItemState::Valid {
            valid_count += 1;
        }
        views.push(resolved.view);
    }
    let count = views.len() as u32;
    Ok(CandidateSetView {
        candidate_set_id: row.candidate_set_id.clone(),
        name: row.name.clone(),
        owner_kind: row.owner_kind,
        owner_session_id: row.owner_session_id.clone(),
        owner_principal: row.owner_principal.clone(),
        revision: row.revision,
        capacity: row.capacity,
        count,
        valid_count,
        invalid_count: count.saturating_sub(valid_count),
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
        expires_at: row.expires_at.clone(),
        items: views,
    })
}

fn owner_scope(auth: &AuthContext) -> (CandidateSetOwnerKind, Option<String>, PrincipalRef) {
    match auth {
        AuthContext::Admin => (
            CandidateSetOwnerKind::Admin,
            None,
            crate::process::sessions::admin_principal_ref(),
        ),
        AuthContext::Session(row) => (
            CandidateSetOwnerKind::Session,
            Some(row.session_id.clone()),
            row.principal.clone(),
        ),
    }
}

fn check_replay(
    conn: &Connection,
    auth: &AuthContext,
    method: &str,
    key: Option<&str>,
    hash: &str,
    now: i64,
) -> Result<Option<Value>, ApiError> {
    let Some(key) = key else {
        return Ok(None);
    };
    crate::storage::store::check_idempotency(
        conn,
        &auth.idempotency_principal(),
        method,
        key,
        hash,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
fn record_idempotency(
    conn: &Connection,
    auth: &AuthContext,
    method: &str,
    key: Option<&str>,
    hash: &str,
    value: &Value,
    now: i64,
    now_text: &str,
) -> Result<(), ApiError> {
    let Some(key) = key else {
        return Ok(());
    };
    crate::storage::store::record_idempotency(
        conn,
        &auth.idempotency_principal(),
        method,
        key,
        hash,
        value,
        now_text,
        now + IDEMPOTENCY_RETENTION_SECONDS as i64,
    )
}

// ---------------------------------------------------------------------------
// candidates.create / get / update / delete / list
// ---------------------------------------------------------------------------

pub(crate) fn create(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    _request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match create_inner(state, auth, values, idempotency_key) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn create_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["name", "capacity", "ttl_seconds", "items"],
        "candidates.create params",
    )?;
    let parsed: CandidatesCreateParams = crate::process::params::deserialize(values)?;
    let name = parse_name(parsed.name.as_ref())?;
    let capacity = validate_capacity(parsed.capacity)?;
    let ttl = validate_ttl(parsed.ttl_seconds)?;
    let raw_items = parsed.items.unwrap_or_default();
    let now = now_epoch();
    let now_text = now_rfc3339();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) =
        check_replay(&tx, auth, "candidates.create", idempotency_key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    purge_expired_sets(&tx, now)?;
    let (owner_kind, owner_session_id, owner_principal) = owner_scope(auth);
    let active_count: i64 = crate::storage::db::map_db(
        "candidate set count",
        tx.query_row(
            "SELECT COUNT(*) FROM candidate_sets
             WHERE owner_kind = ?1
               AND COALESCE(owner_session_id, '') = COALESCE(?2, '')
               AND expires_epoch > ?3",
            params![
                match owner_kind {
                    CandidateSetOwnerKind::Session => "session",
                    CandidateSetOwnerKind::Admin => "admin",
                    CandidateSetOwnerKind::Unknown => "unknown",
                },
                owner_session_id,
                now
            ],
            |row| row.get(0),
        ),
    )?;
    if active_count >= MAX_CANDIDATE_SETS_PER_OWNER as i64 {
        return Err(
            ApiError::new(ErrorCode::Conflict, "candidate set limit reached")
                .with_detail("reason", "candidate_set_limit")
                .with_detail("max_sets", MAX_CANDIDATE_SETS_PER_OWNER),
        );
    }
    let scope = crate::access::AccessScope::load(&tx, auth)?;
    let captured = capture_items(&tx, &scope, &raw_items, capacity, &now_text)?;
    let candidate_set_id = uuid::Uuid::new_v4().to_string();
    let expires_epoch = now + ttl as i64;
    let expires_at = format_epoch(expires_epoch);
    crate::storage::db::map_db(
        "candidate set insert",
        tx.execute(
            "INSERT INTO candidate_sets(
                candidate_set_id, owner_kind, owner_session_id, owner_principal_kind,
                owner_principal_id, name, revision, capacity, created_at, updated_at,
                expires_at, expires_epoch
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?8, ?9, ?10)",
            params![
                candidate_set_id,
                match owner_kind {
                    CandidateSetOwnerKind::Session => "session",
                    CandidateSetOwnerKind::Admin => "admin",
                    CandidateSetOwnerKind::Unknown => "unknown",
                },
                owner_session_id,
                principal_kind_str(owner_principal.kind),
                owner_principal.id,
                name,
                capacity as i64,
                now_text,
                expires_at,
                expires_epoch,
            ],
        ),
    )?;
    insert_items(&tx, &candidate_set_id, &captured, 0)?;
    let row = load_set_row_full(&tx, &candidate_set_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "candidate set missing after insert"))?;
    let view = build_set_view(&tx, &scope, &row, false)?;
    let value = serde_json::to_value(&view)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    record_idempotency(
        &tx,
        auth,
        "candidates.create",
        idempotency_key,
        &hash,
        &value,
        now,
        &now_text,
    )?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

pub(crate) fn get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (get_inner(state, auth, values), false)
}

fn get_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["candidate_set_id", "include_assets"],
        "candidates.get params",
    )?;
    let parsed: CandidatesGetParams = crate::process::params::deserialize(values)?;
    if parsed.candidate_set_id.is_empty() {
        return Err(invalid(
            "candidate_set_id must not be empty",
            "candidate_set_id",
            "invalid_value",
        ));
    }
    let include_assets = parsed.include_assets.unwrap_or(false);
    let now = now_epoch();
    let conn = state.db.lock();
    let row = load_accessible_set(&conn, auth, &parsed.candidate_set_id, now)?;
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    let view = build_set_view(&conn, &scope, &row, include_assets)?;
    serde_json::to_value(&view)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(crate) fn update(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    _request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match update_inner(state, auth, values, idempotency_key) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn update_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "candidate_set_id",
            "expected_revision",
            "name",
            "capacity",
            "ttl_seconds",
            "mode",
            "items",
        ],
        "candidates.update params",
    )?;
    let parsed: CandidatesUpdateParams = crate::process::params::deserialize(values)?;
    if parsed.candidate_set_id.is_empty() {
        return Err(invalid(
            "candidate_set_id must not be empty",
            "candidate_set_id",
            "invalid_value",
        ));
    }
    let name = parse_name(parsed.name.as_ref())?;
    let ttl = match parsed.ttl_seconds {
        Some(_) => Some(validate_ttl(parsed.ttl_seconds)?),
        None => None,
    };
    let now = now_epoch();
    let now_text = now_rfc3339();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) =
        check_replay(&tx, auth, "candidates.update", idempotency_key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = match load_accessible_set(&tx, auth, &parsed.candidate_set_id, now) {
        Ok(row) => row,
        Err(error) => {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Err(error);
        }
    };
    if let Some(expected) = parsed.expected_revision
        && expected != row.revision
    {
        let existing = load_items(&tx, &row.candidate_set_id)?;
        return Err(
            ApiError::new(ErrorCode::StaleRevision, "candidate set revision changed")
                .with_detail(
                    "current",
                    json!({
                        "candidate_set_id": row.candidate_set_id,
                        "revision": row.revision,
                        "capacity": row.capacity,
                        "count": existing.len() as u64,
                    }),
                )
                .with_detail("current_revision", row.revision),
        );
    }
    let new_capacity = validate_capacity(parsed.capacity.or(Some(row.capacity)))?;
    let mode = parsed.mode.unwrap_or(CandidateUpdateMode::Replace);
    let raw_items = parsed.items.unwrap_or_default();
    let existing = load_items(&tx, &row.candidate_set_id)?;
    let start_index = match mode {
        CandidateUpdateMode::Replace => 0,
        CandidateUpdateMode::Append => existing.len(),
    };
    if mode == CandidateUpdateMode::Append && existing.len() > new_capacity as usize {
        return Err(invalid(
            "capacity is smaller than the existing item count",
            "capacity",
            "capacity_below_count",
        )
        .with_detail("capacity", new_capacity)
        .with_detail("count", existing.len() as u64));
    }
    let scope = crate::access::AccessScope::load(&tx, auth)?;
    let captured = capture_items(&tx, &scope, &raw_items, new_capacity, &now_text)?;
    if mode == CandidateUpdateMode::Append {
        let total = existing.len() + captured.len();
        if total > new_capacity as usize {
            return Err(invalid(
                format!("candidate items exceed capacity {new_capacity}"),
                "items",
                "capacity_exceeded",
            )
            .with_detail("capacity", new_capacity)
            .with_detail("count", total as u64));
        }
        // Appending must not duplicate an existing capture.
        let mut seen: std::collections::HashSet<(String, String, Option<String>, Option<String>)> =
            existing
                .iter()
                .map(|item| {
                    (
                        item.asset_id.clone(),
                        item.version_id.clone(),
                        item.sequence_name.clone(),
                        item.frame_key.clone(),
                    )
                })
                .collect();
        for item in &captured {
            let key = (
                item.asset_id.clone(),
                item.version_id.clone(),
                item.sequence_name.clone(),
                item.frame_key.clone(),
            );
            if !seen.insert(key) {
                return Err(invalid(
                    "duplicate candidate reference",
                    "items",
                    "duplicate_candidate_item",
                ));
            }
        }
    } else if captured.len() > new_capacity as usize {
        return Err(invalid(
            format!("candidate items exceed capacity {new_capacity}"),
            "items",
            "capacity_exceeded",
        )
        .with_detail("capacity", new_capacity)
        .with_detail("count", captured.len() as u64));
    }
    let new_revision = row.revision.saturating_add(1);
    let (expires_at, expires_epoch) = match ttl {
        Some(ttl) => {
            let epoch = now + ttl as i64;
            (format_epoch(epoch), epoch)
        }
        None => (row.expires_at.clone(), row.expires_epoch),
    };
    let new_name = name.or(row.name.clone());
    if mode == CandidateUpdateMode::Replace {
        crate::storage::db::map_db(
            "candidate items clear",
            tx.execute(
                "DELETE FROM candidate_items WHERE candidate_set_id = ?1",
                params![row.candidate_set_id],
            ),
        )?;
        insert_items(&tx, &row.candidate_set_id, &captured, 0)?;
    } else {
        insert_items(&tx, &row.candidate_set_id, &captured, start_index)?;
    }
    crate::storage::db::map_db(
        "candidate set update",
        tx.execute(
            "UPDATE candidate_sets
             SET name = ?1, revision = ?2, capacity = ?3, updated_at = ?4,
                 expires_at = ?5, expires_epoch = ?6
             WHERE candidate_set_id = ?7",
            params![
                new_name,
                new_revision as i64,
                new_capacity as i64,
                now_text,
                expires_at,
                expires_epoch,
                row.candidate_set_id,
            ],
        ),
    )?;
    let updated = load_set_row_full(&tx, &row.candidate_set_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "candidate set missing after update"))?;
    let view = build_set_view(&tx, &scope, &updated, false)?;
    let value = serde_json::to_value(&view)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    record_idempotency(
        &tx,
        auth,
        "candidates.update",
        idempotency_key,
        &hash,
        &value,
        now,
        &now_text,
    )?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

pub(crate) fn delete(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    _request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match delete_inner(state, auth, values, idempotency_key) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn delete_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["candidate_set_id"],
        "candidates.delete params",
    )?;
    let parsed: CandidatesDeleteParams = crate::process::params::deserialize(values)?;
    if parsed.candidate_set_id.is_empty() {
        return Err(invalid(
            "candidate_set_id must not be empty",
            "candidate_set_id",
            "invalid_value",
        ));
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) =
        check_replay(&tx, auth, "candidates.delete", idempotency_key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = match load_accessible_set(&tx, auth, &parsed.candidate_set_id, now) {
        Ok(row) => row,
        Err(error) => {
            // Commit lazy expiry deletion before returning not_found.
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Err(error);
        }
    };
    crate::storage::db::map_db(
        "candidate set delete",
        tx.execute(
            "DELETE FROM candidate_sets WHERE candidate_set_id = ?1",
            params![row.candidate_set_id],
        ),
    )?;
    let result = CandidateDeleteResult {
        candidate_set_id: row.candidate_set_id,
        deleted: true,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    record_idempotency(
        &tx,
        auth,
        "candidates.delete",
        idempotency_key,
        &hash,
        &value,
        now,
        &now_text,
    )?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

pub(crate) fn list(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (list_inner(state, auth, values), false)
}

fn list_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["include_assets"],
        "candidates.list params",
    )?;
    let parsed: CandidatesListParams = crate::process::params::deserialize(values)?;
    let include_assets = parsed.include_assets.unwrap_or(false);
    let now = now_epoch();
    let conn = state.db.lock();
    purge_expired_sets(&conn, now)?;
    let mut sql = String::from(
        "SELECT candidate_set_id, owner_kind, owner_session_id, owner_principal_kind,
                owner_principal_id, name, revision, capacity, created_at, updated_at,
                expires_at, expires_epoch
         FROM candidate_sets WHERE expires_epoch > ?1",
    );
    let mut binds: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Integer(now)];
    if !auth.is_admin() {
        match auth.session() {
            Some(session) => {
                sql.push_str(" AND owner_kind = 'session' AND owner_session_id = ?");
                binds.push(rusqlite::types::Value::Text(session.session_id.clone()));
            }
            None => sql.push_str(" AND 0"),
        }
    }
    sql.push_str(" ORDER BY created_at DESC, candidate_set_id ASC");
    let mut statement =
        crate::storage::db::map_db("candidate sets list prepare", conn.prepare(&sql))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(binds), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, i64>(11)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("candidate sets list query", rows)?;
    drop(statement);
    let mut sets = Vec::with_capacity(rows.len());
    for (
        candidate_set_id,
        owner_kind_text,
        owner_session_id,
        owner_principal_kind,
        owner_principal_id,
        name,
        revision,
        capacity,
        created_at,
        updated_at,
        expires_at,
        expires_epoch,
    ) in rows
    {
        let owner_kind = match owner_kind_text.as_str() {
            "session" => CandidateSetOwnerKind::Session,
            "admin" => CandidateSetOwnerKind::Admin,
            _ => {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "invalid candidate owner kind",
                ));
            }
        };
        let principal_kind = match owner_principal_kind.as_str() {
            "ai" => PrincipalKind::Ai,
            "human" => PrincipalKind::Human,
            _ => {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "invalid candidate owner principal",
                ));
            }
        };
        let row = CandidateSetRow {
            candidate_set_id,
            owner_kind,
            owner_session_id,
            owner_principal: PrincipalRef {
                kind: principal_kind,
                id: owner_principal_id,
                display_name: None,
            },
            name,
            revision: revision.max(0) as u64,
            capacity: capacity.max(0) as u32,
            created_at,
            updated_at,
            expires_at,
            expires_epoch,
        };
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let view = build_set_view(&conn, &scope, &row, include_assets)?;
        sets.push(CandidateSetSummary {
            candidate_set_id: view.candidate_set_id,
            name: view.name,
            owner_kind: view.owner_kind,
            owner_session_id: view.owner_session_id,
            owner_principal: view.owner_principal,
            revision: view.revision,
            capacity: view.capacity,
            count: view.count,
            valid_count: view.valid_count,
            invalid_count: view.invalid_count,
            created_at: view.created_at,
            updated_at: view.updated_at,
            expires_at: view.expires_at,
        });
    }
    let result = CandidateSetListResult { sets };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// candidates.preview
// ---------------------------------------------------------------------------

pub(crate) fn preview(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (preview_inner(state, auth, values), false)
}

#[allow(clippy::type_complexity)]
pub(crate) fn fetch_item(
    conn: &Connection,
    set_id: &str,
    index: u32,
) -> Result<CandidateItemRow, ApiError> {
    let row: Option<(
        i64,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
    )> = crate::storage::db::map_db(
        "candidate item lookup",
        conn.query_row(
            "SELECT item_index, item_id, asset_id, version_id, sequence_name, frame_key,
                    metadata_revision
             FROM candidate_items
             WHERE candidate_set_id = ?1 AND item_index = ?2",
            params![set_id, index as i64],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        item_index,
        item_id,
        asset_id,
        version_id,
        sequence_name,
        frame_key,
        metadata_revision,
    )) = row
    else {
        return Err(not_found_reason("candidate_item_not_found").with_detail("index", index));
    };
    Ok(CandidateItemRow {
        index: item_index.max(0) as u32,
        item_id,
        asset_id,
        version_id,
        sequence_name,
        frame_key,
        metadata_revision: metadata_revision.max(0) as u64,
    })
}

fn preview_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "candidate_set_id",
            "index",
            "kind",
            "sequence",
            "frame_key",
            "frame_selector",
            "background",
            "columns",
        ],
        "candidates.preview params",
    )?;
    let parsed: CandidatesPreviewParams = crate::process::params::deserialize(values)?;
    if parsed.candidate_set_id.is_empty() {
        return Err(invalid(
            "candidate_set_id must not be empty",
            "candidate_set_id",
            "invalid_value",
        ));
    }
    let now = now_epoch();
    let (row, state_row, version, asset_id) = {
        let conn = state.db.lock();
        let _set = load_accessible_set(&conn, auth, &parsed.candidate_set_id, now)?;
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let item = fetch_item(&conn, &parsed.candidate_set_id, parsed.index)?;
        let resolved = resolve_item(&conn, &item, false, &scope)?;
        let asset = resolved.asset.clone();
        match (&asset, resolved.view.state) {
            (_, CandidateItemState::Unauthorized) => {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            (None, _) => {
                return Err(not_found_reason("asset_missing"));
            }
            (Some(asset), _) if asset.lifecycle == LifecycleState::Purged => {
                return Err(not_found_reason("asset_purged"));
            }
            (_, CandidateItemState::Missing) => {
                return Err(not_found_reason("version_missing"));
            }
            (_, CandidateItemState::FrameMissing) => {
                return Err(not_found_reason("frame_missing"));
            }
            (_, CandidateItemState::SequenceMissing) => {
                return Err(not_found_reason("sequence_missing"));
            }
            _ => {}
        }
        let Some(version) = assets::load_version(&conn, &item.version_id)? else {
            return Err(not_found_reason("version_missing"));
        };
        if version.asset_id != item.asset_id {
            return Err(not_found_reason("version_missing"));
        }
        let asset_id = item.asset_id.clone();
        (item, resolved.view, version, asset_id)
    };
    let background = parsed
        .background
        .unwrap_or(shiori_api::PreviewBackground::Checkerboard);
    let effective_frame = match parsed.kind {
        shiori_api::PreviewKind::Frame
            if parsed.frame_key.is_some() || parsed.frame_selector.is_some() =>
        {
            parsed.frame_key.as_deref()
        }
        shiori_api::PreviewKind::Frame => state_row.frame_key.as_deref(),
        _ => parsed.frame_key.as_deref(),
    };
    let effective_sequence = match parsed.kind {
        shiori_api::PreviewKind::ContactSheet | shiori_api::PreviewKind::Filmstrip => parsed
            .sequence
            .as_deref()
            .or(state_row.sequence_name.as_deref()),
        _ => parsed.sequence.as_deref(),
    };
    let manifest = crate::preview::build_manifest(
        state,
        &asset_id,
        &version,
        PreviewRequest {
            kind: parsed.kind,
            background,
            sequence: effective_sequence,
            frame_key: effective_frame,
            frame_selector: parsed.frame_selector,
            columns: parsed.columns,
        },
    )?;
    let result = CandidatesPreviewResult {
        candidate_set_id: parsed.candidate_set_id,
        index: row.index,
        item_id: row.item_id,
        asset_id,
        version_id: row.version_id,
        sequence_name: row.sequence_name,
        frame_key: row.frame_key,
        state: state_row.state,
        state_reason: state_row.state_reason,
        current_version_id: state_row.current_version_id,
        hint: state_row.hint,
        preview: manifest,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// candidates.update_metadata
// ---------------------------------------------------------------------------

struct CandidateMetadataPrep {
    index: u32,
    asset_id: String,
    expected_revision: u64,
    expected_version: String,
    mode: MetadataUpdateMode,
    patch: Result<crate::metadata::ParsedPatch, ApiError>,
    normalized_item: Value,
    /// Missing candidate index is reported before patch and asset-state errors
    /// (contract §8.48 per-item prerequisite order).
    item_error: Option<ApiError>,
    state_error: Option<ApiError>,
}

struct ParsedCandidateMetadataItem {
    index: u32,
    mode: MetadataUpdateMode,
    raw_patch: Value,
    patch: Result<crate::metadata::ParsedPatch, ApiError>,
}

struct ParsedCandidateMetadataEnvelope {
    dry_run: bool,
    atomic: bool,
    approval_id: Option<String>,
    items: Vec<ParsedCandidateMetadataItem>,
}

pub(crate) fn update_metadata(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    let result = update_metadata_inner(state, auth, values, idempotency_key, request_id);
    let audit_written = result.is_ok();
    (result, audit_written)
}

/// Shape-only parsing. Candidate visibility/ownership, expiry and item
/// resolution happen after the idempotency check (contract §6.1, §8.48).
fn parse_candidate_metadata_envelope(
    values: &Value,
) -> Result<ParsedCandidateMetadataEnvelope, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "candidate_set_id" | "dry_run" | "atomic" | "approval_id" | "items"
        ) {
            return Err(crate::process::params::unknown_field(
                key,
                "candidates.update_metadata params",
            ));
        }
    }
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let atomic = crate::process::params::optional_bool(object, "atomic")?.unwrap_or(false);
    let approval_id = crate::metadata::commands::parse_optional_approval_id(object, dry_run)?;
    let raw_items = match object.get("items") {
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(invalid("items must be an array", "items", "invalid_type"));
        }
        None => return Err(invalid("missing field `items`", "items", "missing_field")),
    };
    if raw_items.is_empty() {
        return Err(invalid("items must not be empty", "items", "empty_batch"));
    }
    if raw_items.len() > shiori_api::MAX_BATCH_ITEMS {
        return Err(invalid(
            "batch exceeds maximum item count",
            "items",
            "batch_too_large",
        )
        .with_detail("max_items", shiori_api::MAX_BATCH_ITEMS));
    }
    crate::metadata::commands::verify_single_item_approval(&approval_id, raw_items.len())?;
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let Some(item_obj) = raw.as_object() else {
            return Err(invalid("item must be an object", "items", "invalid_type"));
        };
        for key in item_obj.keys() {
            if !matches!(key.as_str(), "index" | "mode" | "patch") {
                return Err(crate::process::params::unknown_field(
                    key,
                    "candidates.update_metadata item",
                ));
            }
        }
        let index_value = item_obj
            .get("index")
            .ok_or_else(|| invalid("missing field `index`", "items", "missing_field"))?;
        let Some(index_number) = index_value.as_u64() else {
            return Err(invalid(
                "index must be a non-negative integer",
                "index",
                "invalid_type",
            ));
        };
        if index_number > u32::MAX as u64 {
            return Err(invalid("index is out of range", "index", "out_of_range"));
        }
        let index = index_number as u32;
        let mode = match item_obj.get("mode") {
            None => MetadataUpdateMode::Merge,
            Some(Value::String(text)) if text == "merge" => MetadataUpdateMode::Merge,
            Some(Value::String(text)) if text == "fill_missing" => MetadataUpdateMode::FillMissing,
            Some(Value::String(_)) => {
                return Err(invalid(
                    "mode must be merge or fill_missing",
                    "mode",
                    "invalid_value",
                ));
            }
            Some(_) => {
                return Err(invalid("mode must be a string", "mode", "invalid_type"));
            }
        };
        let raw_patch = item_obj.get("patch").cloned().unwrap_or(Value::Null);
        let patch = match item_obj.get("patch") {
            None => Err(invalid("missing field `patch`", "patch", "missing_field")),
            Some(raw_patch) => crate::metadata::parse_patch(raw_patch),
        };
        items.push(ParsedCandidateMetadataItem {
            index,
            mode,
            raw_patch,
            patch,
        });
    }
    Ok(ParsedCandidateMetadataEnvelope {
        dry_run,
        atomic,
        approval_id,
        items,
    })
}

fn candidate_state_error(
    item_row: &CandidateItemRow,
    view: &CandidateItemView,
) -> Option<ApiError> {
    match view.state {
        CandidateItemState::Valid => None,
        CandidateItemState::VersionChanged => Some(
            ApiError::new(ErrorCode::StaleVersion, "asset version changed")
                .with_detail(
                    "current",
                    json!({
                        "asset_id": item_row.asset_id,
                        "current_version_id": view.current_version_id,
                    }),
                )
                .with_detail("current_version_id", view.current_version_id.clone())
                .with_detail("state", "version_changed")
                .with_detail("hint", view.hint.clone()),
        ),
        CandidateItemState::Trashed => Some(
            ApiError::new(ErrorCode::Conflict, "asset is not active")
                .with_detail("reason", "asset_not_active")
                .with_detail("state", "trashed"),
        ),
        CandidateItemState::Missing => Some(
            ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "candidate_asset_missing")
                .with_detail("state", "missing"),
        ),
        CandidateItemState::FrameMissing => Some(invalid(
            "captured frame is missing",
            "index",
            "frame_missing",
        )),
        CandidateItemState::SequenceMissing => Some(invalid(
            "captured sequence is missing",
            "index",
            "sequence_missing",
        )),
        CandidateItemState::Unauthorized => Some(
            ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "candidate_asset_missing"),
        ),
        CandidateItemState::Unknown => Some(ApiError::new(
            ErrorCode::Internal,
            "unknown candidate state",
        )),
    }
}

fn resolve_candidate_metadata_items(
    conn: &Connection,
    scope: &crate::access::AccessScope,
    set_id: &str,
    parsed_items: Vec<ParsedCandidateMetadataItem>,
) -> Result<Vec<CandidateMetadataPrep>, ApiError> {
    let mut preps = Vec::with_capacity(parsed_items.len());
    for parsed in parsed_items {
        let item_row = match fetch_item(conn, set_id, parsed.index) {
            Ok(row) => row,
            Err(error) => {
                let normalized_item = crate::approvals::normalized_update_item_value(
                    "",
                    0,
                    None,
                    parsed.mode,
                    &parsed.raw_patch,
                );
                preps.push(CandidateMetadataPrep {
                    index: parsed.index,
                    asset_id: String::new(),
                    expected_revision: 0,
                    expected_version: String::new(),
                    mode: parsed.mode,
                    patch: parsed.patch,
                    normalized_item,
                    item_error: Some(error),
                    state_error: None,
                });
                continue;
            }
        };
        let resolved = resolve_item(conn, &item_row, false, scope)?;
        let state_error = candidate_state_error(&item_row, &resolved.view);
        let patch = parsed.patch.and_then(|patch| {
            crate::metadata::check_self_relations(&patch, &item_row.asset_id).map(|()| patch)
        });
        let normalized_item = crate::approvals::normalized_update_item_value(
            &item_row.asset_id,
            item_row.metadata_revision,
            Some(&item_row.version_id),
            parsed.mode,
            &parsed.raw_patch,
        );
        preps.push(CandidateMetadataPrep {
            index: parsed.index,
            asset_id: item_row.asset_id,
            expected_revision: item_row.metadata_revision,
            expected_version: item_row.version_id,
            mode: parsed.mode,
            patch,
            normalized_item,
            item_error: None,
            state_error,
        });
    }
    Ok(preps)
}

fn update_metadata_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let Some(candidate_set_id_value) = object.get("candidate_set_id") else {
        return Err(invalid(
            "missing field `candidate_set_id`",
            "candidate_set_id",
            "missing_field",
        ));
    };
    let candidate_set_id =
        crate::process::params::require_string(candidate_set_id_value, "candidate_set_id", false)?
            .to_string();

    // Standard idempotency check precedes candidate-set visibility/expiry and
    // item resolution so a replay after set deletion or TTL expiry still
    // returns the stored result (contract §6.1, §8.48).
    let now = now_epoch();
    let hash = crate::storage::store::params_hash(values);
    let dry_run_hint = object
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !dry_run_hint && let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = crate::storage::store::check_idempotency(
            &tx,
            &auth.idempotency_principal(),
            "candidates.update_metadata",
            key,
            &hash,
            now,
        )? {
            let replayed =
                crate::metadata::commands::sanitize_replayed_metadata_result(&tx, auth, replayed)?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
    }

    let (dry_run, atomic, approval_id, preps, normalized_items) = {
        let conn = state.db.lock();
        let _set = load_accessible_set(&conn, auth, &candidate_set_id, now)?;
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let envelope = parse_candidate_metadata_envelope(values)?;
        let preps =
            resolve_candidate_metadata_items(&conn, &scope, &candidate_set_id, envelope.items)?;
        let normalized_items: Vec<Value> = preps
            .iter()
            .map(|item| item.normalized_item.clone())
            .collect();
        (
            envelope.dry_run,
            envelope.atomic,
            envelope.approval_id,
            preps,
            normalized_items,
        )
    };
    if approval_id.is_some()
        && let Err(error) = crate::approvals::expire_due(state)
    {
        return Err(error);
    }
    let approval_retry = approval_id
        .as_ref()
        .map(|approval_id| crate::approvals::BoundRetrySpec {
            action: crate::approvals::ACTION_UPDATE_METADATA,
            approval_id: approval_id.clone(),
            normalized_params: json!({ "items": [normalized_items[0].clone()] }),
        });
    let mut normalizer: Option<crate::metadata::TagNormalizer> = None;
    let result = crate::metadata::commands::run_metadata_batch(
        state,
        auth,
        values,
        "candidates.update_metadata",
        idempotency_key,
        dry_run,
        atomic,
        true,
        approval_retry.as_ref(),
        preps,
        |item: &CandidateMetadataPrep| item.asset_id.clone(),
        |conn, item, now_text, any_changed, approval| {
            if let Some(error) = &item.item_error {
                let result = CandidateUpdateMetadataItemResult {
                    index: item.index,
                    asset_id: item.asset_id.clone(),
                    ok: false,
                    error: Some(error.clone()),
                    applied: false,
                    status: UpdateMetadataItemStatus::Failed,
                    changed_fields: Vec::new(),
                    skipped_fields: Vec::new(),
                    metadata_revision: None,
                    metadata: None,
                };
                return Ok(crate::metadata::commands::BatchItem::failed(
                    result,
                    error.clone(),
                ));
            }
            if let Err(error) = &item.patch {
                // Patch structure and self-relation errors precede candidate
                // state errors (contract §8.48).
                let result = CandidateUpdateMetadataItemResult {
                    index: item.index,
                    asset_id: item.asset_id.clone(),
                    ok: false,
                    error: Some(error.clone()),
                    applied: false,
                    status: UpdateMetadataItemStatus::Failed,
                    changed_fields: Vec::new(),
                    skipped_fields: Vec::new(),
                    metadata_revision: None,
                    metadata: None,
                };
                return Ok(crate::metadata::commands::BatchItem::failed(
                    result,
                    error.clone(),
                ));
            }
            if let Some(error) = &item.state_error {
                let result = CandidateUpdateMetadataItemResult {
                    index: item.index,
                    asset_id: item.asset_id.clone(),
                    ok: false,
                    error: Some(error.clone()),
                    applied: false,
                    status: UpdateMetadataItemStatus::Failed,
                    changed_fields: Vec::new(),
                    skipped_fields: Vec::new(),
                    metadata_revision: None,
                    metadata: None,
                };
                return Ok(crate::metadata::commands::BatchItem::failed(
                    result,
                    error.clone(),
                ));
            }
            if normalizer.is_none() {
                normalizer = Some(crate::metadata::controlled_terms::load_normalizer(conn)?);
            }
            let prep = assets::UpdateMetadataPrep {
                asset_id: item.asset_id.clone(),
                expected_revision: item.expected_revision,
                expected_version: Some(item.expected_version.clone()),
                mode: item.mode,
                patch: item.patch.clone(),
                normalized_item: item.normalized_item.clone(),
            };
            let outcome = assets::process_update_metadata_item(
                conn,
                auth,
                &prep,
                dry_run,
                normalizer.as_ref(),
                now_text,
                request_id,
                "candidates.update_metadata",
                any_changed,
                approval,
                atomic,
            )?;
            let mapped = CandidateUpdateMetadataItemResult {
                index: item.index,
                asset_id: outcome.value.asset_id,
                ok: outcome.value.ok,
                error: outcome.value.error,
                applied: outcome.value.applied,
                status: outcome.value.status,
                changed_fields: outcome.value.changed_fields,
                skipped_fields: outcome.value.skipped_fields,
                metadata_revision: outcome.value.metadata_revision,
                metadata: outcome.value.metadata,
            };
            Ok(match (outcome.ok, outcome.error) {
                (true, _) => crate::metadata::commands::BatchItem::ok(mapped),
                (false, Some(error)) => crate::metadata::commands::BatchItem::failed(mapped, error),
                (false, None) => {
                    let error = assets::not_found_error();
                    crate::metadata::commands::BatchItem::failed(mapped, error)
                }
            })
        },
        |items, success_count, failure_count| {
            let result = CandidateUpdateMetadataResult {
                candidate_set_id,
                dry_run,
                atomic,
                items,
                success_count,
                failure_count,
                status: crate::metadata::commands::batch_status(success_count, failure_count),
            };
            serde_json::to_value(&result)
                .map_err(|error| crate::storage::db::internal_error("result encode", error))
        },
    );
    match result {
        Err(mut error) if atomic && !dry_run && approval_retry.is_none() => {
            crate::approvals::patch_atomic_restricted_failures(
                state,
                auth,
                crate::approvals::ACTION_UPDATE_METADATA,
                &normalized_items,
                request_id,
                &mut error,
            )?;
            Err(error)
        }
        other => other,
    }
}
