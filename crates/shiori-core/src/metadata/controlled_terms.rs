//! Controlled vocabulary: `admin.controlled_terms.list/set` plus the loader
//! every tag-normalizing path shares (contract §8.30, §7.1).

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ControlledTerm, ControlledTermSetParams, ControlledTermSetResult,
    ControlledTermsListResult, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS,
};

use crate::metadata::TagNormalizer;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

const MAX_ALIASES: usize = 32;
const MAX_TERM_CHARS: usize = 64;

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(crate) fn load_terms(conn: &Connection) -> Result<Vec<ControlledTerm>, ApiError> {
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
    let mut terms = Vec::with_capacity(rows.len());
    for (canonical, aliases_json) in rows {
        let aliases: Vec<String> = serde_json::from_str(&aliases_json).map_err(|error| {
            crate::storage::db::internal_error("controlled terms decode", error)
        })?;
        terms.push(ControlledTerm { canonical, aliases });
    }
    Ok(terms)
}

pub(crate) fn load_normalizer(conn: &Connection) -> Result<TagNormalizer, ApiError> {
    let terms = load_terms(conn)?;
    Ok(TagNormalizer::from_terms(terms.iter().map(|term| {
        (term.canonical.as_str(), term.aliases.as_slice())
    })))
}

fn ascii_key(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

pub(crate) fn list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "controlled terms list params")?;
        let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let terms = load_terms(&conn)?;
        let result = ControlledTermsListResult { terms };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

fn parse_set(values: &Value) -> Result<ControlledTermSetParams, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["canonical", "aliases"],
        "controlled terms set params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let canonical_value = object.get("canonical").ok_or_else(|| {
        crate::process::params::invalid_params("missing field `canonical`")
            .with_detail("field", "canonical")
            .with_detail("reason", "missing_field")
    })?;
    let canonical = crate::process::params::require_string(canonical_value, "canonical", true)?
        .trim()
        .to_string();
    if canonical.is_empty() {
        return Err(invalid(
            "canonical must not be empty",
            "canonical",
            "invalid_value",
        ));
    }
    if canonical.chars().count() > MAX_TERM_CHARS {
        return Err(invalid(
            "canonical exceeds 64 characters",
            "canonical",
            "too_long",
        ));
    }
    let Some(aliases_value) = object.get("aliases") else {
        return Err(
            crate::process::params::invalid_params("missing field `aliases`")
                .with_detail("field", "aliases")
                .with_detail("reason", "missing_field"),
        );
    };
    let Some(raw_aliases) = aliases_value.as_array() else {
        return Err(invalid(
            "aliases must be an array of strings",
            "aliases",
            "invalid_type",
        ));
    };
    if raw_aliases.len() > MAX_ALIASES {
        return Err(invalid(
            "aliases may contain at most 32 entries",
            "aliases",
            "too_long",
        ));
    }
    let canonical_key = ascii_key(&canonical);
    let mut aliases = Vec::with_capacity(raw_aliases.len());
    let mut seen: Vec<String> = Vec::with_capacity(raw_aliases.len());
    for raw in raw_aliases {
        let Some(text) = raw.as_str() else {
            return Err(invalid(
                "aliases must be an array of strings",
                "aliases",
                "invalid_type",
            ));
        };
        let alias = text.trim();
        if alias.is_empty() {
            return Err(invalid(
                "aliases must not be empty after trimming",
                "aliases",
                "invalid_value",
            ));
        }
        if alias.chars().count() > MAX_TERM_CHARS {
            return Err(invalid(
                "alias exceeds 64 characters",
                "aliases",
                "too_long",
            ));
        }
        let key = ascii_key(alias);
        if key == canonical_key {
            return Err(invalid(
                "alias must differ from the canonical name",
                "aliases",
                "invalid_value",
            ));
        }
        if seen.contains(&key) {
            return Err(invalid(
                "aliases must not repeat",
                "aliases",
                "invalid_value",
            ));
        }
        seen.push(key);
        aliases.push(alias.to_string());
    }
    Ok(ControlledTermSetParams { canonical, aliases })
}

pub(crate) fn set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.controlled_terms.set";
    let parsed = parse_set(values)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }

    let terms = load_terms(&tx)?;
    let own_key = ascii_key(&parsed.canonical);
    let own_aliases: Vec<String> = parsed
        .aliases
        .iter()
        .map(|alias| ascii_key(alias))
        .collect();
    for term in &terms {
        if ascii_key(&term.canonical) == own_key {
            continue;
        }
        let mut forms: Vec<(String, String)> =
            vec![(ascii_key(&term.canonical), term.canonical.clone())];
        for alias in &term.aliases {
            forms.push((ascii_key(alias), alias.clone()));
        }
        let hits_own_alias = own_aliases
            .iter()
            .any(|alias| forms.iter().any(|(key, _)| key == alias));
        // A new canonical name that equals another term's alias would make
        // that name normalize to the other term, so it is a conflict too.
        let hits_own_canonical = forms.iter().any(|(key, _)| *key == own_key);
        if hits_own_alias || hits_own_canonical {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "alias conflicts with another controlled term",
            )
            .with_detail("reason", "alias_conflict")
            .with_detail("canonical", term.canonical.clone()));
        }
    }
    let existing = terms
        .iter()
        .find(|term| ascii_key(&term.canonical) == own_key);
    let previous_aliases = existing.map(|term| term.aliases.clone());
    let unchanged = previous_aliases.as_deref() == Some(parsed.aliases.as_slice());
    let canonical = match existing {
        // The stored spelling of an existing name wins so a case-only
        // difference in the request stays idempotent.
        Some(term) if ascii_key(&term.canonical) == own_key => term.canonical.clone(),
        _ => parsed.canonical.clone(),
    };
    if !unchanged {
        let aliases_json = serde_json::to_string(&parsed.aliases).map_err(|error| {
            crate::storage::db::internal_error("controlled terms encode", error)
        })?;
        crate::storage::db::map_db(
            "controlled term upsert",
            tx.execute(
                "INSERT INTO controlled_terms(canonical, aliases_json) VALUES (?1, ?2)
                 ON CONFLICT(canonical) DO UPDATE SET aliases_json = excluded.aliases_json",
                params![canonical, aliases_json],
            ),
        )?;
        let resource = format!("controlled_term:{canonical}");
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
                    "canonical": canonical,
                    "aliases": parsed.aliases,
                    "previous_aliases": previous_aliases,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::set_setting(&tx, "search_documents_reconcile", "true")?;
        crate::storage::store::bump_index_generation(&tx)?;
    }
    let result = ControlledTermSetResult {
        term: ControlledTerm {
            canonical,
            aliases: parsed.aliases,
        },
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    if !unchanged {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !unchanged {
        crate::analysis::mark_analysis_dirty();
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}
