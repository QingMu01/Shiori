//! Authoritative rights facts (`assets.rights.get`, `admin.rights.*`,
//! contract §8.56+).
//!
//! Every asset carries one rights row with seven fields. Each field has an
//! explicit `known` flag so "unknown" is distinct from an empty value. Each
//! revision appends a history entry with per-field before/after values; reverts
//! replay that history into a new revision instead of deleting it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    AdminRightsBackfillItemResult, AdminRightsBackfillParams, AdminRightsBackfillResult,
    AdminRightsGetParams, AdminRightsRevertParams, AdminRightsReviseParams, ApiError, BatchStatus,
    ErrorCode, FieldSourceKind, IDEMPOTENCY_RETENTION_SECONDS, MAX_BATCH_ITEMS, PrincipalKind,
    RightsBackfillItemStatus, RightsField, RightsFieldChange, RightsFieldUpdate, RightsFieldValue,
    RightsGetParams, RightsHistoryEntry, RightsReviewStatus, RightsSource, RightsStatus,
    RightsView,
};

use crate::access::AccessScope;
use crate::assets::{self, AssetRow};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub const SEED_POLICY: &str = "schema_v17_seed";
pub const POLICY_REVISE: &str = "rights_revise";
pub const POLICY_BACKFILL: &str = "rights_backfill";
pub const POLICY_REVERT: &str = "rights_revert";

pub const EVENT_RIGHTS_UPDATED: &str = "asset.rights_updated";
pub const EVENT_RIGHTS_BACKFILLED: &str = "asset.rights_backfilled";
pub const EVENT_RIGHTS_REVERTED: &str = "asset.rights_reverted";

const MAX_TEXT_CHARS: usize = 512;

pub fn not_found_error() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

pub fn field_out_of_scope(field: &str) -> ApiError {
    ApiError::new(ErrorCode::OutOfScope, "field is not readable")
        .with_detail("field", field)
        .with_detail("reason", "field_out_of_scope")
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn source_kind_from_str(text: &str) -> FieldSourceKind {
    match text {
        "import" => FieldSourceKind::Import,
        "ai" => FieldSourceKind::Ai,
        "human" => FieldSourceKind::Human,
        "admin" => FieldSourceKind::Admin,
        _ => FieldSourceKind::System,
    }
}

/// In-memory snapshot of one asset's rights row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RightsState {
    pub revision: u64,
    pub fields: BTreeMap<RightsField, RightsFieldValue>,
    pub valid_from_epoch: Option<i64>,
    pub valid_until_epoch: Option<i64>,
}

impl RightsState {
    pub fn unknown(revision: u64) -> Self {
        let mut fields = BTreeMap::new();
        for field in RightsField::ALL {
            fields.insert(field, RightsFieldValue::default());
        }
        Self {
            revision,
            fields,
            valid_from_epoch: None,
            valid_until_epoch: None,
        }
    }

    pub fn field(&self, field: RightsField) -> &RightsFieldValue {
        static UNKNOWN: RightsFieldValue = RightsFieldValue {
            known: false,
            value: None,
        };
        self.fields.get(&field).unwrap_or(&UNKNOWN)
    }

    pub fn status_at(&self, now: i64) -> RightsStatus {
        let until = self.field(RightsField::ValidUntil);
        if !until.known {
            return RightsStatus::Unknown;
        }
        match self.valid_until_epoch {
            Some(epoch) if now >= epoch => RightsStatus::Expired,
            Some(_) => RightsStatus::Valid,
            None => RightsStatus::Unknown,
        }
    }

    pub fn review_status(&self) -> Option<RightsReviewStatus> {
        let value = self.field(RightsField::ReviewStatus);
        if !value.known {
            return None;
        }
        match value.value.as_deref() {
            Some("unreviewed") => Some(RightsReviewStatus::Unreviewed),
            Some("accepted") => Some(RightsReviewStatus::Accepted),
            Some("rejected") => Some(RightsReviewStatus::Rejected),
            Some("unknown") | None => Some(RightsReviewStatus::Unknown),
            _ => None,
        }
    }
}

pub fn seed_rights(conn: &Connection, asset_id: &str, now_text: &str) -> Result<(), ApiError> {
    let updated_by = json!({
        "kind": "system",
        "principal_id": SEED_POLICY,
    });
    let updated_by_json = serde_json::to_string(&updated_by)
        .map_err(|error| crate::storage::db::internal_error("rights seed encode", error))?;
    crate::storage::db::map_db(
        "rights seed insert",
        conn.execute(
            "INSERT OR IGNORE INTO asset_rights(
                asset_id, revision, updated_at, updated_by_json
             ) VALUES (?1, 1, ?2, ?3)",
            params![asset_id, now_text, updated_by_json],
        ),
    )?;
    let source = RightsSource {
        kind: FieldSourceKind::System,
        principal_kind: None,
        principal_id: Some(SEED_POLICY.to_string()),
        session_id: None,
        adapter: None,
        written_at: now_text.to_string(),
        reason: None,
        policy: Some(SEED_POLICY.to_string()),
        batch_id: None,
    };
    let source_json = serde_json::to_string(&source)
        .map_err(|error| crate::storage::db::internal_error("rights seed source encode", error))?;
    crate::storage::db::map_db(
        "rights seed history insert",
        conn.execute(
            "INSERT OR IGNORE INTO asset_rights_history(
                asset_id, revision, at, source_json, changes_json, batch_id
             ) VALUES (?1, 1, ?2, ?3, '[]', NULL)",
            params![asset_id, now_text, source_json],
        ),
    )?;
    Ok(())
}

fn row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64, RightsState, String)> {
    let known = |index: usize| row.get::<_, i64>(index).map(|value| value != 0);
    let mut fields = BTreeMap::new();
    fields.insert(
        RightsField::SourceCredential,
        RightsFieldValue {
            known: known(1)?,
            value: row.get::<_, Option<String>>(2)?,
        },
    );
    fields.insert(
        RightsField::LicenseScope,
        RightsFieldValue {
            known: known(3)?,
            value: row.get::<_, Option<String>>(4)?,
        },
    );
    fields.insert(
        RightsField::ValidFrom,
        RightsFieldValue {
            known: known(5)?,
            value: row.get::<_, Option<String>>(6)?,
        },
    );
    fields.insert(
        RightsField::ValidUntil,
        RightsFieldValue {
            known: known(8)?,
            value: row.get::<_, Option<String>>(9)?,
        },
    );
    fields.insert(
        RightsField::ResponsibleParty,
        RightsFieldValue {
            known: known(11)?,
            value: row.get::<_, Option<String>>(12)?,
        },
    );
    let review_known = known(13)?;
    let review_text: Option<String> = row.get(14)?;
    fields.insert(
        RightsField::ReviewStatus,
        RightsFieldValue {
            known: review_known,
            value: if review_known {
                review_text.or_else(|| Some("unknown".to_string()))
            } else {
                None
            },
        },
    );
    fields.insert(
        RightsField::Note,
        RightsFieldValue {
            known: known(15)?,
            value: row.get::<_, Option<String>>(16)?,
        },
    );
    let revision = row.get::<_, i64>(17)?.max(0) as u64;
    let state = RightsState {
        revision,
        fields,
        valid_from_epoch: row.get::<_, Option<i64>>(7)?,
        valid_until_epoch: row.get::<_, Option<i64>>(10)?,
    };
    Ok((
        row.get::<_, String>(0)?,
        revision as i64,
        state,
        row.get::<_, String>(18)?,
    ))
}

const RIGHTS_COLUMNS: &str = "asset_id, \
    source_credential_known, source_credential, \
    license_scope_known, license_scope, \
    valid_from_known, valid_from, valid_from_epoch, \
    valid_until_known, valid_until, valid_until_epoch, \
    responsible_party_known, responsible_party, \
    review_status_known, review_status, \
    note_known, note, revision, updated_by_json";

pub fn load_state(conn: &Connection, asset_id: &str) -> Result<Option<RightsState>, ApiError> {
    let sql = format!("SELECT {RIGHTS_COLUMNS} FROM asset_rights WHERE asset_id = ?1");
    let row = crate::storage::db::map_db(
        "rights lookup",
        conn.query_row(&sql, params![asset_id], row_from_row)
            .optional(),
    )?;
    Ok(row.map(|(_, _, state, _)| state))
}

pub fn load_state_or_unknown(conn: &Connection, asset_id: &str) -> Result<RightsState, ApiError> {
    Ok(load_state(conn, asset_id)?.unwrap_or_else(|| RightsState::unknown(1)))
}

/// Loads the rights rows of all active assets in one query keyed by asset id.
pub(crate) fn load_active_states(
    conn: &Connection,
) -> Result<HashMap<String, RightsState>, ApiError> {
    let sql = format!(
        "SELECT {RIGHTS_COLUMNS} FROM asset_rights
         WHERE asset_id IN (
             SELECT a.asset_id FROM assets a
             WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
         )"
    );
    let mut statement = crate::storage::db::map_db("active rights prepare", conn.prepare(&sql))?;
    let rows = statement
        .query_map([], row_from_row)
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("active rights query", rows)?;
    let mut states = HashMap::with_capacity(rows.len());
    for (asset_id, _, state, _) in rows {
        states.insert(asset_id, state);
    }
    Ok(states)
}

pub(crate) fn load_history(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<RightsHistoryEntry>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "rights history prepare",
        conn.prepare(
            "SELECT revision, at, source_json, changes_json FROM asset_rights_history
             WHERE asset_id = ?1 ORDER BY revision ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("rights history query", rows)?;
    let mut history = Vec::with_capacity(rows.len());
    for (revision, at, source_json, changes_json) in rows {
        let source = decode_source(&source_json)?;
        let changes: Vec<RightsFieldChange> =
            serde_json::from_str(&changes_json).map_err(|error| {
                crate::storage::db::internal_error("rights history changes decode", error)
            })?;
        history.push(RightsHistoryEntry {
            revision: revision.max(0) as u64,
            at,
            source,
            changes,
        });
    }
    Ok(history)
}

fn decode_source(raw: &str) -> Result<RightsSource, ApiError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| crate::storage::db::internal_error("rights source decode", error))?;
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .map(source_kind_from_str)
        .unwrap_or(FieldSourceKind::System);
    let principal_kind = match value.get("principal_kind").and_then(Value::as_str) {
        Some("ai") => Some(PrincipalKind::Ai),
        Some("human") => Some(PrincipalKind::Human),
        _ => None,
    };
    Ok(RightsSource {
        kind,
        principal_kind,
        principal_id: value
            .get("principal_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        session_id: value
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        adapter: value
            .get("adapter")
            .and_then(Value::as_str)
            .map(str::to_string),
        written_at: value
            .get("written_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        reason: value
            .get("reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        policy: value
            .get("policy")
            .and_then(Value::as_str)
            .map(str::to_string),
        batch_id: value
            .get("batch_id")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn current_fields_json(state: &RightsState) -> Value {
    let mut object = serde_json::Map::new();
    for field in RightsField::ALL {
        object.insert(
            field.as_str().to_string(),
            serde_json::to_value(state.field(field)).unwrap_or(Value::Null),
        );
    }
    Value::Object(object)
}

fn stale_revision_error(state: &RightsState, asset_id: &str, now: i64) -> ApiError {
    ApiError::new(ErrorCode::StaleRevision, "rights revision changed").with_detail(
        "current",
        json!({
            "asset_id": asset_id,
            "revision": state.revision,
            "status": state.status_at(now),
            "fields": current_fields_json(state),
        }),
    )
}

pub fn parse_rfc3339_utc(text: &str, field: &str) -> Result<(String, i64), ApiError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(invalid(
            format!("{field} must not be empty"),
            field,
            "invalid_value",
        ));
    }
    let parsed = DateTime::parse_from_rfc3339(trimmed).map_err(|_| {
        invalid(
            format!("{field} must be an RFC 3339 timestamp with timezone"),
            field,
            "invalid_time_format",
        )
    })?;
    let utc: DateTime<Utc> = parsed.with_timezone(&Utc);
    let normalized = utc.to_rfc3339_opts(SecondsFormat::Secs, true);
    Ok((normalized, utc.timestamp()))
}

fn normalize_value(
    field: RightsField,
    update: &RightsFieldUpdate,
) -> Result<(RightsFieldValue, Option<i64>), ApiError> {
    let field_name = field.as_str();
    if !update.known {
        if let Some(value) = &update.value
            && !value.is_empty()
        {
            return Err(invalid(
                format!("{field_name} known=false requires value to be omitted or null"),
                field_name,
                "value_not_allowed",
            ));
        }
        return Ok((RightsFieldValue::default(), None));
    }
    let Some(raw) = &update.value else {
        return Err(invalid(
            format!("{field_name} known=true requires a value"),
            field_name,
            "missing_value",
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid(
            format!("{field_name} must not be empty"),
            field_name,
            "invalid_value",
        ));
    }
    match field {
        RightsField::ValidFrom | RightsField::ValidUntil => {
            let (normalized, epoch) = parse_rfc3339_utc(raw, field_name)?;
            Ok((
                RightsFieldValue {
                    known: true,
                    value: Some(normalized),
                },
                Some(epoch),
            ))
        }
        RightsField::ReviewStatus => {
            let parsed = match trimmed {
                "unknown" => "unknown",
                "unreviewed" => "unreviewed",
                "accepted" => "accepted",
                "rejected" => "rejected",
                _ => {
                    return Err(invalid(
                        "review_status must be unknown, unreviewed, accepted or rejected",
                        field_name,
                        "invalid_value",
                    ));
                }
            };
            Ok((
                RightsFieldValue {
                    known: true,
                    value: Some(parsed.to_string()),
                },
                None,
            ))
        }
        _ => {
            let limit = if field == RightsField::Note {
                4096
            } else {
                MAX_TEXT_CHARS
            };
            if trimmed.chars().count() > limit {
                return Err(invalid(
                    format!("{field_name} exceeds {limit} characters"),
                    field_name,
                    "too_long",
                ));
            }
            Ok((
                RightsFieldValue {
                    known: true,
                    value: Some(trimmed.to_string()),
                },
                None,
            ))
        }
    }
}

fn normalize_updates(
    updates: &BTreeMap<String, RightsFieldUpdate>,
) -> Result<Vec<(RightsField, RightsFieldValue, Option<i64>)>, ApiError> {
    let mut normalized = Vec::with_capacity(updates.len());
    for (key, update) in updates {
        let Some(field) = RightsField::parse_text(key) else {
            return Err(invalid(
                format!("unknown rights field `{key}`"),
                key,
                "unknown_field",
            ));
        };
        let (value, epoch) = normalize_value(field, update)?;
        normalized.push((field, value, epoch));
    }
    Ok(normalized)
}

fn normalize_reason(raw: &Option<String>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.chars().count() > 1024 {
        return Err(invalid(
            "reason exceeds 1024 characters",
            "reason",
            "too_long",
        ));
    }
    Ok((!trimmed.is_empty()).then_some(trimmed.to_string()))
}

fn build_source(auth: &AuthContext, now_text: &str) -> RightsSource {
    match auth {
        AuthContext::Admin => RightsSource {
            kind: FieldSourceKind::Admin,
            principal_kind: None,
            principal_id: Some(crate::process::sessions::ADMIN_PRINCIPAL_ID.to_string()),
            session_id: None,
            adapter: None,
            written_at: now_text.to_string(),
            reason: None,
            policy: None,
            batch_id: None,
        },
        AuthContext::Session(row) => RightsSource {
            kind: match row.principal.kind {
                PrincipalKind::Ai => FieldSourceKind::Ai,
                PrincipalKind::Human => FieldSourceKind::Human,
            },
            principal_kind: Some(row.principal.kind),
            principal_id: Some(row.principal.id.clone()),
            session_id: Some(row.session_id.clone()),
            adapter: Some(row.adapter.clone()),
            written_at: now_text.to_string(),
            reason: None,
            policy: None,
            batch_id: None,
        },
    }
}

fn apply_changes_to_state(
    state: &RightsState,
    changes: &[(RightsField, RightsFieldValue, Option<i64>)],
) -> RightsState {
    let mut next = state.clone();
    for (field, value, epoch) in changes {
        next.fields.insert(*field, value.clone());
        match field {
            RightsField::ValidFrom => next.valid_from_epoch = *epoch,
            RightsField::ValidUntil => next.valid_until_epoch = *epoch,
            _ => {}
        }
    }
    next
}

#[allow(clippy::too_many_arguments)]
fn persist_revision(
    conn: &Connection,
    asset_id: &str,
    next: &RightsState,
    source: &RightsSource,
    changes: &[RightsFieldChange],
    batch_id: Option<&str>,
    now_text: &str,
    updated_by_json: &str,
) -> Result<(), ApiError> {
    let fetch = |field: RightsField| {
        let value = next.field(field);
        (if value.known { 1i64 } else { 0i64 }, value.value.clone())
    };
    let (sc_k, sc_v) = fetch(RightsField::SourceCredential);
    let (ls_k, ls_v) = fetch(RightsField::LicenseScope);
    let (vf_k, vf_v) = fetch(RightsField::ValidFrom);
    let (vu_k, vu_v) = fetch(RightsField::ValidUntil);
    let (rp_k, rp_v) = fetch(RightsField::ResponsibleParty);
    let (rs_k, rs_v) = fetch(RightsField::ReviewStatus);
    let (note_k, note_v) = fetch(RightsField::Note);
    let review_text = rs_v.unwrap_or_else(|| "unknown".to_string());
    crate::storage::db::map_db(
        "rights update",
        conn.execute(
            "UPDATE asset_rights SET
                source_credential_known = ?1, source_credential = ?2,
                license_scope_known = ?3, license_scope = ?4,
                valid_from_known = ?5, valid_from = ?6, valid_from_epoch = ?7,
                valid_until_known = ?8, valid_until = ?9, valid_until_epoch = ?10,
                responsible_party_known = ?11, responsible_party = ?12,
                review_status_known = ?13, review_status = ?14,
                note_known = ?15, note = ?16,
                revision = ?17, updated_at = ?18, updated_by_json = ?19
             WHERE asset_id = ?20",
            params![
                sc_k,
                sc_v,
                ls_k,
                ls_v,
                vf_k,
                vf_v,
                next.valid_from_epoch,
                vu_k,
                vu_v,
                next.valid_until_epoch,
                rp_k,
                rp_v,
                rs_k,
                review_text,
                note_k,
                note_v,
                next.revision as i64,
                now_text,
                updated_by_json,
                asset_id,
            ],
        ),
    )?;
    let source_json = serde_json::to_string(source)
        .map_err(|error| crate::storage::db::internal_error("rights source encode", error))?;
    let changes_json = serde_json::to_string(changes)
        .map_err(|error| crate::storage::db::internal_error("rights changes encode", error))?;
    crate::storage::db::map_db(
        "rights history insert",
        conn.execute(
            "INSERT INTO asset_rights_history(
                asset_id, revision, at, source_json, changes_json, batch_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                asset_id,
                next.revision as i64,
                now_text,
                source_json,
                changes_json,
                batch_id,
            ],
        ),
    )?;
    Ok(())
}

fn diff_changes(
    current: &RightsState,
    updates: &[(RightsField, RightsFieldValue, Option<i64>)],
) -> Vec<RightsFieldChange> {
    updates
        .iter()
        .filter_map(|(field, value, _)| {
            let before = current.field(*field);
            if before == value {
                return None;
            }
            Some(RightsFieldChange {
                field: field.as_str().to_string(),
                before: before.clone(),
                after: value.clone(),
            })
        })
        .collect()
}

fn history_field_sources(
    history: &[RightsHistoryEntry],
    allowed: Option<&BTreeSet<RightsField>>,
) -> BTreeMap<String, RightsSource> {
    let mut sources: BTreeMap<String, RightsSource> = BTreeMap::new();
    let mut seed_source = RightsSource {
        kind: FieldSourceKind::System,
        principal_kind: None,
        principal_id: Some(SEED_POLICY.to_string()),
        session_id: None,
        adapter: None,
        written_at: String::new(),
        reason: None,
        policy: Some(SEED_POLICY.to_string()),
        batch_id: None,
    };
    if let Some(first) = history.first() {
        seed_source = first.source.clone();
    }
    for field in RightsField::ALL {
        sources.insert(field.as_str().to_string(), seed_source.clone());
    }
    for entry in history {
        for change in &entry.changes {
            if let Some(field) = RightsField::parse_text(&change.field) {
                sources.insert(field.as_str().to_string(), entry.source.clone());
            }
        }
    }
    if let Some(allowed) = allowed {
        sources.retain(|name, _| {
            RightsField::parse_text(name)
                .map(|field| allowed.contains(&field))
                .unwrap_or(false)
        });
    }
    sources
}

fn build_view(
    conn: &Connection,
    asset_id: &str,
    include_history: bool,
    allowed: Option<&BTreeSet<RightsField>>,
    now: i64,
) -> Result<RightsView, ApiError> {
    let state = load_state(conn, asset_id)?.ok_or_else(not_found_error)?;
    let history_entries = load_history(conn, asset_id)?;
    let mut fields = BTreeMap::new();
    for field in RightsField::ALL {
        if allowed.is_some_and(|set| !set.contains(&field)) {
            continue;
        }
        fields.insert(field.as_str().to_string(), state.field(field).clone());
    }
    let status = match allowed {
        Some(set) if !set.contains(&RightsField::ValidUntil) => RightsStatus::Unknown,
        _ => state.status_at(now),
    };
    let field_sources = history_field_sources(&history_entries, allowed);
    let history = if include_history {
        let entries: Vec<RightsHistoryEntry> = history_entries
            .into_iter()
            .filter_map(|mut entry| {
                if let Some(set) = allowed {
                    let had_changes = !entry.changes.is_empty();
                    entry.changes.retain(|change| {
                        RightsField::parse_text(&change.field)
                            .map(|field| set.contains(&field))
                            .unwrap_or(false)
                    });
                    if had_changes && entry.changes.is_empty() {
                        return None;
                    }
                }
                Some(entry)
            })
            .collect();
        Some(entries)
    } else {
        None
    };
    Ok(RightsView {
        asset_id: asset_id.to_string(),
        revision: state.revision,
        status,
        fields,
        field_sources,
        history,
    })
}

fn load_active_asset(conn: &Connection, asset_id: &str) -> Result<AssetRow, ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Err(not_found_error());
    };
    if asset.lifecycle == shiori_api::LifecycleState::Purged {
        return Err(not_found_error());
    }
    Ok(asset)
}

/// Validates a raw `fields` array before typed deserialization so unknown
/// names keep the contract's `invalid_request` + `unknown_field` details.
fn validate_rights_fields_params(values: &Value) -> Result<(), ApiError> {
    let Some(object) = values.as_object() else {
        return Ok(());
    };
    let Some(raw_fields) = object.get("fields") else {
        return Ok(());
    };
    if raw_fields.is_null() {
        return Ok(());
    }
    let Some(items) = raw_fields.as_array() else {
        return Err(invalid(
            "fields must be an array of rights field names",
            "fields",
            "invalid_type",
        ));
    };
    for item in items {
        let Some(name) = item.as_str() else {
            return Err(invalid(
                "fields must be an array of rights field names",
                "fields",
                "invalid_type",
            ));
        };
        if RightsField::parse_text(name).is_none() {
            return Err(invalid(
                format!("unknown rights field `{name}`"),
                "fields",
                "unknown_field",
            )
            .with_detail("value", name));
        }
    }
    Ok(())
}

/// Data-channel read (`assets.rights.get`): visibility and field-level read
/// access are enforced; hidden assets report not found.
pub fn assets_get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        validate_rights_fields_params(values)?;
        let parsed: RightsGetParams = crate::process::params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(
                crate::process::params::invalid_params("asset_id must not be empty")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        let conn = state.db.lock();
        let asset = load_active_asset(&conn, &parsed.asset_id)?;
        let scope = AccessScope::load(&conn, auth)?;
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(not_found_error());
        }
        let mut allowed: BTreeSet<RightsField> = BTreeSet::new();
        let requested: Option<Vec<RightsField>> = parsed.fields.clone();
        if let Some(fields) = &requested {
            for field in fields {
                if !scope.can_read_field(&asset.asset_id, &asset.placement_path, field.as_str()) {
                    return Err(field_out_of_scope(field.as_str()));
                }
                allowed.insert(*field);
            }
        } else {
            for field in RightsField::ALL {
                if scope.can_read_field(&asset.asset_id, &asset.placement_path, field.as_str()) {
                    allowed.insert(field);
                }
            }
        }
        let include_history = parsed.include_history.unwrap_or(false);
        let view = build_view(
            &conn,
            &parsed.asset_id,
            include_history,
            Some(&allowed),
            now_epoch(),
        )?;
        serde_json::to_value(&view)
            .map_err(|error| crate::storage::db::internal_error("rights encode", error))
    })();
    (result, false)
}

pub fn admin_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &["asset_id", "include_history"],
            "admin.rights.get params",
        )?;
        let parsed: AdminRightsGetParams = crate::process::params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(
                crate::process::params::invalid_params("asset_id must not be empty")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        let conn = state.db.lock();
        load_active_asset(&conn, &parsed.asset_id)?;
        let view = build_view(
            &conn,
            &parsed.asset_id,
            parsed.include_history.unwrap_or(false),
            None,
            now_epoch(),
        )?;
        serde_json::to_value(&view)
            .map_err(|error| crate::storage::db::internal_error("rights encode", error))
    })();
    (result, false)
}

fn updated_by_for_auth(auth: &AuthContext) -> String {
    serde_json::to_string(&auth.actor_ref()).unwrap_or_else(|_| "{}".to_string())
}

pub fn revise(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match revise_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn revise_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.rights.revise";
    crate::process::params::check_known_keys(
        values,
        &["asset_id", "expected_revision", "updates", "reason"],
        "admin.rights.revise params",
    )?;
    let parsed: AdminRightsReviseParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    if parsed.updates.is_empty() {
        return Err(invalid(
            "updates must not be empty",
            "updates",
            "empty_batch",
        ));
    }
    let updates = normalize_updates(&parsed.updates)?;
    let reason = normalize_reason(&parsed.reason)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let updated_by_json = updated_by_for_auth(auth);

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let asset = load_active_asset(&tx, &parsed.asset_id)?;
    let current = load_state_or_unknown(&tx, &asset.asset_id)?;
    if current.revision != parsed.expected_revision {
        return Err(stale_revision_error(&current, &asset.asset_id, now));
    }
    let changes = diff_changes(&current, &updates);
    let value = if changes.is_empty() {
        let view = build_view(&tx, &asset.asset_id, false, None, now)?;
        serde_json::to_value(&view)
            .map_err(|error| crate::storage::db::internal_error("rights encode", error))?
    } else {
        let next_state = apply_changes_to_state(
            &current,
            &updates
                .iter()
                .filter(|(field, _, _)| changes.iter().any(|change| change.field == field.as_str()))
                .cloned()
                .collect::<Vec<_>>(),
        );
        let mut next = next_state;
        next.revision = current.revision.saturating_add(1);
        let mut source = build_source(auth, &now_text);
        source.reason = reason.clone();
        source.policy = Some(POLICY_REVISE.to_string());
        persist_revision(
            &tx,
            &asset.asset_id,
            &next,
            &source,
            &changes,
            None,
            &now_text,
            &updated_by_json,
        )?;
        let resource = format!("asset_rights:{}", asset.asset_id);
        crate::storage::store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some(&resource),
                "ok",
                None,
                json!({
                    "asset_id": asset.asset_id,
                    "previous_revision": current.revision,
                    "revision": next.revision,
                    "changed_fields": changes.iter().map(|c| c.field.clone()).collect::<Vec<_>>(),
                    "changes": changes,
                    "reason": reason,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::insert_event(
            &tx,
            EVENT_RIGHTS_UPDATED,
            &now_text,
            &json!({
                "asset_id": asset.asset_id,
                "revision": next.revision,
                "changed_fields": changes.iter().map(|c| c.field.clone()).collect::<Vec<_>>(),
                "reason": reason,
            }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        crate::storage::store::bump_index_generation(&tx)?;
        let view = build_view(&tx, &asset.asset_id, false, None, now)?;
        serde_json::to_value(&view)
            .map_err(|error| crate::storage::db::internal_error("rights encode", error))?
    };
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    if !changes.is_empty() {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !changes.is_empty() {
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

fn validate_batch_id(raw: &Option<String>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw else { return Ok(None) };
    let valid = !raw.is_empty()
        && raw.chars().count() <= 128
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-'));
    if !valid {
        return Err(invalid(
            "batch_id must be 1-128 characters of A-Za-z0-9._:-",
            "batch_id",
            "invalid_batch_id",
        ));
    }
    Ok(Some(raw.clone()))
}

pub fn backfill(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match backfill_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn backfill_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.rights.backfill";
    crate::process::params::check_known_keys(
        values,
        &["dry_run", "atomic", "batch_id", "items"],
        "admin.rights.backfill params",
    )?;
    let parsed: AdminRightsBackfillParams = crate::process::params::deserialize(values)?;
    if parsed.items.is_empty() {
        return Err(invalid("items must not be empty", "items", "empty_batch"));
    }
    if parsed.items.len() > MAX_BATCH_ITEMS {
        return Err(invalid(
            "items exceeds maximum item count",
            "items",
            "batch_too_large",
        )
        .with_detail("max_items", MAX_BATCH_ITEMS));
    }
    let batch_id =
        validate_batch_id(&parsed.batch_id)?.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let dry_run = parsed.dry_run.unwrap_or(false);
    let atomic = parsed.atomic.unwrap_or(false);
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let updated_by_json = updated_by_for_auth(auth);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if !dry_run
        && let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }

    let mut results: Vec<AdminRightsBackfillItemResult> = Vec::with_capacity(parsed.items.len());
    let mut failures: Vec<Value> = Vec::new();
    let mut any_changed = false;
    for item in &parsed.items {
        let outcome = (|| -> Result<AdminRightsBackfillItemResult, ApiError> {
            if item.asset_id.is_empty() {
                return Err(
                    crate::process::params::invalid_params("asset_id must not be empty")
                        .with_detail("field", "asset_id")
                        .with_detail("reason", "invalid_value"),
                );
            }
            if item.updates.is_empty() {
                return Err(invalid(
                    "updates must not be empty",
                    "updates",
                    "empty_batch",
                ));
            }
            let updates = normalize_updates(&item.updates)?;
            let asset = load_active_asset(&tx, &item.asset_id)?;
            let current = load_state_or_unknown(&tx, &asset.asset_id)?;
            if let Some(expected) = item.expected_revision
                && expected != current.revision
            {
                return Err(stale_revision_error(&current, &asset.asset_id, now));
            }
            let mut skipped_fields = Vec::new();
            let mut effective: Vec<(RightsField, RightsFieldValue, Option<i64>)> = Vec::new();
            for (field, value, epoch) in updates {
                if current.field(field).known {
                    skipped_fields.push(field.as_str().to_string());
                    continue;
                }
                if value != RightsFieldValue::default() {
                    effective.push((field, value, epoch));
                }
            }
            let changes = diff_changes(&current, &effective);
            if changes.is_empty() {
                return Ok(AdminRightsBackfillItemResult {
                    asset_id: asset.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    status: if dry_run {
                        RightsBackfillItemStatus::WouldUnchanged
                    } else {
                        RightsBackfillItemStatus::Unchanged
                    },
                    changed_fields: Vec::new(),
                    skipped_fields,
                    revision: Some(current.revision),
                    rights: Some(build_view(&tx, &asset.asset_id, false, None, now)?),
                });
            }
            let changed_fields: Vec<String> =
                changes.iter().map(|change| change.field.clone()).collect();
            if dry_run {
                return Ok(AdminRightsBackfillItemResult {
                    asset_id: asset.asset_id.clone(),
                    ok: true,
                    error: None,
                    applied: false,
                    status: RightsBackfillItemStatus::WouldUpdate,
                    changed_fields,
                    skipped_fields,
                    revision: Some(current.revision),
                    rights: None,
                });
            }
            let mut next = apply_changes_to_state(
                &current,
                &effective
                    .iter()
                    .filter(|(field, _, _)| {
                        changed_fields.iter().any(|name| name == field.as_str())
                    })
                    .cloned()
                    .collect::<Vec<_>>(),
            );
            next.revision = current.revision.saturating_add(1);
            let mut source = build_source(auth, &now_text);
            source.policy = Some(POLICY_BACKFILL.to_string());
            source.batch_id = Some(batch_id.clone());
            persist_revision(
                &tx,
                &asset.asset_id,
                &next,
                &source,
                &changes,
                Some(&batch_id),
                &now_text,
                &updated_by_json,
            )?;
            let resource = format!("asset_rights:{}", asset.asset_id);
            crate::storage::store::insert_audit(
                &tx,
                &auth.audit_record(
                    &now_text,
                    request_id,
                    METHOD,
                    Some(&resource),
                    "ok",
                    None,
                    json!({
                        "asset_id": asset.asset_id,
                        "batch_id": batch_id,
                        "previous_revision": current.revision,
                        "revision": next.revision,
                        "changed_fields": changed_fields,
                        "skipped_fields": skipped_fields,
                        "changes": changes,
                    }),
                ),
            )
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            crate::storage::store::insert_event(
                &tx,
                EVENT_RIGHTS_BACKFILLED,
                &now_text,
                &json!({
                    "asset_id": asset.asset_id,
                    "batch_id": batch_id,
                    "revision": next.revision,
                    "changed_fields": changed_fields,
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            any_changed = true;
            Ok(AdminRightsBackfillItemResult {
                asset_id: asset.asset_id.clone(),
                ok: true,
                error: None,
                applied: true,
                status: RightsBackfillItemStatus::Updated,
                changed_fields,
                skipped_fields,
                revision: Some(next.revision),
                rights: Some(build_view(&tx, &asset.asset_id, false, None, now)?),
            })
        })();
        match outcome {
            Ok(result) => results.push(result),
            Err(error) => {
                failures.push(json!({
                    "asset_id": item.asset_id,
                    "error": serde_json::to_value(&error).unwrap_or(Value::Null),
                }));
                results.push(AdminRightsBackfillItemResult {
                    asset_id: item.asset_id.clone(),
                    ok: false,
                    error: Some(error),
                    applied: false,
                    status: RightsBackfillItemStatus::Failed,
                    changed_fields: Vec::new(),
                    skipped_fields: Vec::new(),
                    revision: None,
                    rights: None,
                });
            }
        }
    }
    if atomic && !dry_run && !failures.is_empty() {
        drop(tx);
        drop(conn);
        return Err(ApiError::new(ErrorCode::Conflict, "atomic batch aborted")
            .with_detail("reason", "atomic_batch_aborted")
            .with_detail("failures", failures));
    }
    if any_changed {
        crate::storage::store::bump_index_generation(&tx)?;
    }
    let success_count = results.iter().filter(|item| item.ok).count() as u32;
    let failure_count = results.len() as u32 - success_count;
    let status = if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    };
    let result = AdminRightsBackfillResult {
        dry_run,
        atomic,
        batch_id,
        status,
        success_count,
        failure_count,
        items: results,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("rights backfill encode", error))?;
    if dry_run {
        drop(tx);
        return Ok(value);
    }
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    if any_changed {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    if any_changed {
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

pub fn revert(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match revert_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn revert_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.rights.revert";
    crate::process::params::check_known_keys(
        values,
        &[
            "asset_id",
            "expected_revision",
            "to_revision",
            "fields",
            "reason",
        ],
        "admin.rights.revert params",
    )?;
    validate_rights_fields_params(values)?;
    let parsed: AdminRightsRevertParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    if parsed.to_revision == 0 {
        return Err(invalid(
            "to_revision must be at least 1",
            "to_revision",
            "out_of_range",
        ));
    }
    let selected: Option<BTreeSet<RightsField>> = match &parsed.fields {
        None => None,
        Some(fields) => {
            if fields.is_empty() {
                return Err(invalid(
                    "fields must not be empty when provided",
                    "fields",
                    "empty_batch",
                ));
            }
            Some(fields.iter().copied().collect())
        }
    };
    let reason = normalize_reason(&parsed.reason)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let updated_by_json = updated_by_for_auth(auth);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let asset = load_active_asset(&tx, &parsed.asset_id)?;
    let current = load_state_or_unknown(&tx, &asset.asset_id)?;
    if current.revision != parsed.expected_revision {
        return Err(stale_revision_error(&current, &asset.asset_id, now));
    }
    if parsed.to_revision > current.revision {
        return Err(invalid(
            "to_revision is newer than the current revision",
            "to_revision",
            "out_of_range",
        ));
    }
    let history = load_history(&tx, &asset.asset_id)?;
    let mut target = RightsState::unknown(1);
    for entry in &history {
        if entry.revision > parsed.to_revision {
            break;
        }
        for change in &entry.changes {
            let Some(field) = RightsField::parse_text(&change.field) else {
                continue;
            };
            target.fields.insert(field, change.after.clone());
            if field == RightsField::ValidFrom || field == RightsField::ValidUntil {
                let epoch = change
                    .after
                    .value
                    .as_deref()
                    .and_then(|text| parse_rfc3339_utc(text, field.as_str()).ok())
                    .map(|(_, epoch)| epoch);
                if field == RightsField::ValidFrom {
                    target.valid_from_epoch = epoch;
                } else {
                    target.valid_until_epoch = epoch;
                }
            }
        }
    }
    let updates: Vec<(RightsField, RightsFieldValue, Option<i64>)> = RightsField::ALL
        .iter()
        .filter(|field| selected.as_ref().is_none_or(|set| set.contains(field)))
        .map(|field| {
            let value = target.field(*field).clone();
            let epoch = match field {
                RightsField::ValidFrom => target.valid_from_epoch,
                RightsField::ValidUntil => target.valid_until_epoch,
                _ => None,
            };
            (*field, value, epoch)
        })
        .collect();
    let changes = diff_changes(&current, &updates);
    let value = if changes.is_empty() {
        let view = build_view(&tx, &asset.asset_id, false, None, now)?;
        serde_json::to_value(&view)
            .map_err(|error| crate::storage::db::internal_error("rights encode", error))?
    } else {
        let changed_fields: Vec<String> =
            changes.iter().map(|change| change.field.clone()).collect();
        let mut next = apply_changes_to_state(
            &current,
            &updates
                .iter()
                .filter(|(field, _, _)| changed_fields.iter().any(|name| name == field.as_str()))
                .cloned()
                .collect::<Vec<_>>(),
        );
        next.revision = current.revision.saturating_add(1);
        let mut source = build_source(auth, &now_text);
        source.reason = reason.clone();
        source.policy = Some(POLICY_REVERT.to_string());
        persist_revision(
            &tx,
            &asset.asset_id,
            &next,
            &source,
            &changes,
            None,
            &now_text,
            &updated_by_json,
        )?;
        let resource = format!("asset_rights:{}", asset.asset_id);
        crate::storage::store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some(&resource),
                "ok",
                None,
                json!({
                    "asset_id": asset.asset_id,
                    "to_revision": parsed.to_revision,
                    "previous_revision": current.revision,
                    "revision": next.revision,
                    "changed_fields": changed_fields,
                    "changes": changes,
                    "reason": reason,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::insert_event(
            &tx,
            EVENT_RIGHTS_REVERTED,
            &now_text,
            &json!({
                "asset_id": asset.asset_id,
                "to_revision": parsed.to_revision,
                "revision": next.revision,
                "changed_fields": changed_fields,
                "reason": reason,
            }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        crate::storage::store::bump_index_generation(&tx)?;
        let view = build_view(&tx, &asset.asset_id, false, None, now)?;
        serde_json::to_value(&view)
            .map_err(|error| crate::storage::db::internal_error("rights encode", error))?
    };
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    if !changes.is_empty() {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !changes.is_empty() {
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

/// Seeds rights rows for assets created through insert helpers.
pub fn seed_for_new_asset(
    conn: &Connection,
    asset_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    seed_rights(conn, asset_id, now_text)
}
