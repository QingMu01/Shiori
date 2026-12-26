//! Independent read access control (`admin.access.rule.*`, contract §8.57+).
//!
//! Rules bind a principal (not a session or adapter). A principal with no
//! rules keeps the v1 full-library read behavior. Once any rule exists for the
//! principal, reads are deny-by-default: allow rules union, deny rules win,
//! and the admin channel bypasses all rules.

pub(crate) mod audit_read;
pub(crate) mod rights;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    AccessCollectionScope, AccessEffect, AccessFieldScope, AccessResourceScope,
    AccessRuleDeleteParams, AccessRuleDeleteResult, AccessRuleGetParams, AccessRuleListParams,
    AccessRuleListResult, AccessRuleSetParams, AccessRuleSetResult, AccessRuleView, ActorRef,
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, MAX_BATCH_ITEMS, MachineSuggestions,
    MetadataFields, MetadataRevisionEntry, MetadataView, PrincipalKind,
};

use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub const EVENT_ACCESS_RULES_CHANGED: &str = "access.rules_changed";

/// Fields covered by field-level read access rules: descriptive metadata
/// fields, collection membership, the seven rights fields and derived outputs.
pub const ACCESS_FIELD_NAMES: &[&str] = &[
    "title",
    "summary",
    "description",
    "category",
    "series",
    "applicable_scenes",
    "avoid_scenes",
    "notes",
    "tags",
    "relations",
    "collections",
    "source_credential",
    "license_scope",
    "valid_from",
    "valid_until",
    "responsible_party",
    "review_status",
    "note",
    "machine_suggestions",
    "ocr",
];

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

fn principal_kind_as_str(kind: PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Ai => "ai",
        PrincipalKind::Human => "human",
    }
}

fn parse_principal_kind(text: &str) -> PrincipalKind {
    match text {
        "human" => PrincipalKind::Human,
        _ => PrincipalKind::Ai,
    }
}

fn parse_effect(text: &str) -> AccessEffect {
    match text {
        "deny" => AccessEffect::Deny,
        _ => AccessEffect::Allow,
    }
}

fn parse_resource_scope(text: &str) -> AccessResourceScope {
    match text {
        "asset_ids" => AccessResourceScope::AssetIds,
        "placement_prefix" => AccessResourceScope::PlacementPrefix,
        _ => AccessResourceScope::All,
    }
}

fn parse_field_scope(text: &str) -> AccessFieldScope {
    match text {
        "names" => AccessFieldScope::Names,
        _ => AccessFieldScope::All,
    }
}

fn parse_collection_scope(text: &str) -> AccessCollectionScope {
    match text {
        "ids" => AccessCollectionScope::Ids,
        _ => AccessCollectionScope::All,
    }
}

#[derive(Debug, Clone)]
pub struct AccessRuleRow {
    pub rule_id: String,
    pub principal_kind: PrincipalKind,
    pub principal_id: String,
    pub effect: AccessEffect,
    pub resource_scope: AccessResourceScope,
    pub asset_ids: Vec<String>,
    pub placement_prefix: Option<String>,
    pub field_scope: AccessFieldScope,
    pub fields: Vec<String>,
    pub collection_scope: AccessCollectionScope,
    pub collection_ids: Vec<String>,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    pub updated_by: ActorRef,
}

impl AccessRuleRow {
    pub fn view(&self) -> AccessRuleView {
        AccessRuleView {
            rule_id: self.rule_id.clone(),
            principal_kind: self.principal_kind,
            principal_id: self.principal_id.clone(),
            effect: self.effect,
            resource_scope: self.resource_scope,
            asset_ids: self.asset_ids.clone(),
            placement_prefix: self.placement_prefix.clone(),
            field_scope: self.field_scope,
            fields: self.fields.clone(),
            collection_scope: self.collection_scope,
            collection_ids: self.collection_ids.clone(),
            revision: self.revision,
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            updated_by: self.updated_by.clone(),
        }
    }

    fn resource_matches(&self, asset_id: &str, placement_path: &str) -> bool {
        match self.resource_scope {
            AccessResourceScope::All => true,
            AccessResourceScope::AssetIds => self.asset_ids.iter().any(|id| id == asset_id),
            AccessResourceScope::PlacementPrefix => self
                .placement_prefix
                .as_deref()
                .is_some_and(|prefix| placement_within(placement_path, prefix)),
        }
    }

    fn field_covers(&self, field: &str) -> bool {
        match self.field_scope {
            AccessFieldScope::All => true,
            AccessFieldScope::Names => self.fields.iter().any(|name| name == field),
        }
    }

    fn collection_covers(&self, collection_id: &str) -> bool {
        match self.collection_scope {
            AccessCollectionScope::All => true,
            AccessCollectionScope::Ids => self.collection_ids.iter().any(|id| id == collection_id),
        }
    }

    fn field_covers_any(&self) -> bool {
        self.field_scope == AccessFieldScope::All || !self.fields.is_empty()
    }
}

fn placement_within(path: &str, prefix: &str) -> bool {
    crate::assets::placement::placement_within_target(path, prefix)
}

fn decode_json_array(raw: &str, context: &str) -> Result<Vec<String>, ApiError> {
    serde_json::from_str(raw).map_err(|error| crate::storage::db::internal_error(context, error))
}

fn decode_resource_json(resource_json: &str, scope_text: &str) -> (Vec<String>, Option<String>) {
    let value: Value = serde_json::from_str(resource_json).unwrap_or(Value::Null);
    match scope_text {
        "asset_ids" => {
            let ids = value
                .get("asset_ids")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            (ids, None)
        }
        "placement_prefix" => (
            Vec::new(),
            value
                .get("placement_prefix")
                .and_then(Value::as_str)
                .map(str::to_string),
        ),
        _ => (Vec::new(), None),
    }
}

const RULE_COLUMNS: &str = "rule_id, principal_kind, principal_id, effect, resource_scope, \
    resource_json, field_scope, fields_json, collection_scope, collection_ids_json, revision, \
    created_at, updated_at, updated_by_json";

fn load_rule_row(conn: &Connection, rule_id: &str) -> Result<Option<AccessRuleRow>, ApiError> {
    let sql = format!("SELECT {RULE_COLUMNS} FROM access_rules WHERE rule_id = ?1");
    let raw = crate::storage::db::map_db(
        "access rule lookup",
        conn.query_row(&sql, params![rule_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
            ))
        })
        .optional(),
    )?;
    let Some((
        rule_id,
        principal_kind,
        principal_id,
        effect,
        resource_scope,
        resource_json,
        field_scope,
        fields_json,
        collection_scope,
        collection_ids_json,
        revision,
        created_at,
        updated_at,
        updated_by_json,
    )) = raw
    else {
        return Ok(None);
    };
    let resource_json_value: Value = serde_json::from_str(&resource_json).unwrap_or(Value::Null);
    let _ = resource_json_value;
    let updated_by: ActorRef = serde_json::from_str(&updated_by_json).unwrap_or(ActorRef {
        kind: shiori_api::ActorKind::Admin,
        principal_id: Some(crate::process::sessions::ADMIN_PRINCIPAL_ID.to_string()),
        session_id: None,
    });
    let (asset_ids, placement_prefix) = decode_resource_json(&resource_json, &resource_scope);
    Ok(Some(AccessRuleRow {
        rule_id,
        principal_kind: parse_principal_kind(&principal_kind),
        principal_id,
        effect: parse_effect(&effect),
        resource_scope: parse_resource_scope(&resource_scope),
        asset_ids,
        placement_prefix,
        field_scope: parse_field_scope(&field_scope),
        fields: decode_json_array(&fields_json, "access rule fields decode")?,
        collection_scope: parse_collection_scope(&collection_scope),
        collection_ids: decode_json_array(&collection_ids_json, "access rule collections decode")?,
        revision: revision.max(0) as u64,
        created_at,
        updated_at,
        updated_by,
    }))
}

fn load_principal_rules(
    conn: &Connection,
    kind: PrincipalKind,
    principal_id: &str,
) -> Result<Vec<AccessRuleRow>, ApiError> {
    let sql = format!(
        "SELECT {RULE_COLUMNS} FROM access_rules
         WHERE principal_kind = ?1 AND principal_id = ?2 ORDER BY rule_id ASC"
    );
    let mut statement = crate::storage::db::map_db("access rules prepare", conn.prepare(&sql))?;
    let ids = statement
        .query_map(params![principal_kind_as_str(kind), principal_id], |row| {
            row.get::<_, String>(0)
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let ids = crate::storage::db::map_db("access rules query", ids)?;
    let mut rules = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(rule) = load_rule_row(conn, &id)? {
            rules.push(rule);
        }
    }
    Ok(rules)
}

/// Evaluated read scope for one principal. `admin` and principals with no
/// rules are unrestricted (v1 behavior).
#[derive(Debug, Clone)]
pub struct AccessScope {
    unrestricted: bool,
    rules: Vec<AccessRuleRow>,
}

impl AccessScope {
    pub fn unrestricted() -> Self {
        Self {
            unrestricted: true,
            rules: Vec::new(),
        }
    }

    pub fn admin() -> Self {
        Self::unrestricted()
    }

    pub fn load(conn: &Connection, auth: &AuthContext) -> Result<Self, ApiError> {
        if auth.is_admin() {
            return Ok(Self::admin());
        }
        let Some(session) = auth.session() else {
            return Ok(Self::admin());
        };
        let rules = load_principal_rules(conn, session.principal.kind, &session.principal.id)?;
        let unrestricted = rules.is_empty();
        Ok(Self {
            unrestricted,
            rules,
        })
    }

    /// Scope for a task owner identified by principal (even when the owning
    /// session has been revoked).
    pub fn load_for_principal(
        conn: &Connection,
        kind: PrincipalKind,
        principal_id: &str,
    ) -> Result<Self, ApiError> {
        let rules = load_principal_rules(conn, kind, principal_id)?;
        let unrestricted = rules.is_empty();
        Ok(Self {
            unrestricted,
            rules,
        })
    }

    /// Scope for an export delivery's owner: admin owns unrestricted; a
    /// session owner resolves the principal from the session row even after
    /// revocation so rule changes still apply before publish.
    pub fn for_delivery_owner(
        conn: &Connection,
        owner_kind: &str,
        owner_session_id: Option<&str>,
    ) -> Result<Self, ApiError> {
        if owner_kind == "admin" {
            return Ok(Self::admin());
        }
        let Some(session_id) = owner_session_id else {
            return Ok(Self::unrestricted());
        };
        match crate::process::sessions::find_session_by_id(conn, session_id)? {
            Some(row) => Self::load_for_principal(conn, row.principal.kind, &row.principal.id),
            None => Ok(Self {
                unrestricted: false,
                rules: Vec::new(),
            }),
        }
    }

    pub fn is_unrestricted(&self) -> bool {
        self.unrestricted
    }

    /// True when the principal has at least one rule (deny-by-default).
    pub fn is_restricted(&self) -> bool {
        !self.unrestricted
    }

    pub fn can_read_asset(&self, asset_id: &str, placement_path: &str) -> bool {
        if self.unrestricted {
            return true;
        }
        let allow = self.rules.iter().any(|rule| {
            rule.effect == AccessEffect::Allow
                && rule.field_covers_any()
                && rule.resource_matches(asset_id, placement_path)
        });
        if !allow {
            return false;
        }
        // A deny rule that limits only some fields does not hide the asset
        // itself; it only hides those fields.
        let full_deny = self.rules.iter().any(|rule| {
            rule.effect == AccessEffect::Deny
                && rule.field_scope == AccessFieldScope::All
                && rule.resource_matches(asset_id, placement_path)
        });
        !full_deny
    }

    pub fn can_read_asset_by_id(
        &self,
        conn: &Connection,
        asset_id: &str,
    ) -> Result<bool, ApiError> {
        if self.unrestricted {
            return Ok(true);
        }
        let placement_path: Option<String> = crate::storage::db::map_db(
            "access asset placement lookup",
            conn.query_row(
                "SELECT placement_path FROM assets
                 WHERE asset_id = ?1 AND lifecycle != 'purged'",
                params![asset_id],
                |row| row.get(0),
            )
            .optional(),
        )?;
        let Some(placement_path) = placement_path else {
            return Ok(false);
        };
        Ok(self.can_read_asset(asset_id, &placement_path))
    }

    /// Whether a hypothetical asset at `placement_path` would be inside the
    /// principal's resource scope (used for move/import/save-as targets).
    pub fn can_access_placement(&self, placement_path: &str) -> bool {
        if self.unrestricted {
            return true;
        }
        let matches_placement = |rule: &AccessRuleRow| -> bool {
            match rule.resource_scope {
                AccessResourceScope::All => true,
                AccessResourceScope::PlacementPrefix => rule
                    .placement_prefix
                    .as_deref()
                    .is_some_and(|prefix| placement_within(placement_path, prefix)),
                AccessResourceScope::AssetIds => false,
            }
        };
        let allow = self
            .rules
            .iter()
            .any(|rule| rule.effect == AccessEffect::Allow && matches_placement(rule));
        if !allow {
            return false;
        }
        !self.rules.iter().any(|rule| {
            rule.effect == AccessEffect::Deny
                && rule.field_scope == AccessFieldScope::All
                && matches_placement(rule)
        })
    }

    pub fn can_read_field(&self, asset_id: &str, placement_path: &str, field: &str) -> bool {
        if self.unrestricted {
            return true;
        }
        if !self.can_read_asset(asset_id, placement_path) {
            return false;
        }
        let allow = self.rules.iter().any(|rule| {
            rule.effect == AccessEffect::Allow
                && rule.resource_matches(asset_id, placement_path)
                && rule.field_covers(field)
        });
        if !allow {
            return false;
        }
        let deny = self.rules.iter().any(|rule| {
            rule.effect == AccessEffect::Deny
                && rule.resource_matches(asset_id, placement_path)
                && rule.field_covers(field)
        });
        !deny
    }

    pub fn can_read_field_by_id(
        &self,
        conn: &Connection,
        asset_id: &str,
        field: &str,
    ) -> Result<bool, ApiError> {
        if self.unrestricted {
            return Ok(true);
        }
        let placement_path: Option<String> = crate::storage::db::map_db(
            "access asset placement lookup",
            conn.query_row(
                "SELECT placement_path FROM assets
                 WHERE asset_id = ?1 AND lifecycle != 'purged'",
                params![asset_id],
                |row| row.get(0),
            )
            .optional(),
        )?;
        let Some(placement_path) = placement_path else {
            return Ok(false);
        };
        Ok(self.can_read_field(asset_id, &placement_path, field))
    }

    /// Whether the field is readable for at least some asset under this
    /// scope. Used to reject explicit field-scoped filters and facets that can
    /// never be satisfied without revealing row-level data.
    pub fn field_potentially_readable(&self, field: &str) -> bool {
        if self.unrestricted {
            return true;
        }
        let always_denied = self.rules.iter().any(|rule| {
            rule.effect == AccessEffect::Deny
                && rule.resource_scope == AccessResourceScope::All
                && rule.field_covers(field)
        });
        if always_denied {
            return false;
        }
        self.rules
            .iter()
            .any(|rule| rule.effect == AccessEffect::Allow && rule.field_covers(field))
    }

    pub fn can_read_collection(&self, collection_id: &str) -> bool {
        if self.unrestricted {
            return true;
        }
        let allow = self.rules.iter().any(|rule| {
            rule.effect == AccessEffect::Allow && rule.collection_covers(collection_id)
        });
        if !allow {
            return false;
        }
        !self
            .rules
            .iter()
            .any(|rule| rule.effect == AccessEffect::Deny && rule.collection_covers(collection_id))
    }

    pub fn filter_metadata_fields(
        &self,
        conn: &Connection,
        asset_id: &str,
        placement_path: &str,
        metadata: &mut MetadataFields,
    ) -> Result<(), ApiError> {
        if self.unrestricted {
            return Ok(());
        }
        if !self.can_read_field(asset_id, placement_path, "title") {
            metadata.title = None;
        }
        if !self.can_read_field(asset_id, placement_path, "summary") {
            metadata.summary = None;
        }
        if !self.can_read_field(asset_id, placement_path, "description") {
            metadata.description = None;
        }
        if !self.can_read_field(asset_id, placement_path, "category") {
            metadata.category = None;
        }
        if !self.can_read_field(asset_id, placement_path, "series") {
            metadata.series = None;
        }
        if !self.can_read_field(asset_id, placement_path, "applicable_scenes") {
            metadata.applicable_scenes.clear();
        }
        if !self.can_read_field(asset_id, placement_path, "avoid_scenes") {
            metadata.avoid_scenes.clear();
        }
        if !self.can_read_field(asset_id, placement_path, "notes") {
            metadata.notes = None;
        }
        if !self.can_read_field(asset_id, placement_path, "tags") {
            metadata.tags.clear();
        }
        if !self.can_read_field(asset_id, placement_path, "relations") {
            metadata.relations.clear();
        } else {
            let mut visible = Vec::with_capacity(metadata.relations.len());
            for relation in &metadata.relations {
                if self.can_read_asset_by_id(conn, &relation.asset_id)? {
                    visible.push(relation.clone());
                }
            }
            metadata.relations = visible;
        }
        if !self.can_read_field(asset_id, placement_path, "collections") {
            metadata.collections.clear();
        } else {
            metadata
                .collections
                .retain(|collection_id| self.can_read_collection(collection_id));
        }
        Ok(())
    }

    pub fn filter_metadata_view(
        &self,
        conn: &Connection,
        asset_id: &str,
        placement_path: &str,
        view: &mut MetadataView,
    ) -> Result<(), ApiError> {
        if self.unrestricted {
            return Ok(());
        }
        self.filter_metadata_fields(conn, asset_id, placement_path, &mut view.fields)?;
        view.field_sources
            .retain(|field, _| self.can_read_field(asset_id, placement_path, field));
        let mut filtered_history = Vec::with_capacity(view.history.len());
        for entry in view.history.drain(..) {
            let had_changes = !entry.changes.is_empty();
            let mut changes = Vec::with_capacity(entry.changes.len());
            for mut change in entry.changes {
                if !self.can_read_field(asset_id, placement_path, &change.field) {
                    continue;
                }
                if change.field == "collections" {
                    change.before =
                        filter_collection_value(&change.before, |id| self.can_read_collection(id));
                    change.after =
                        filter_collection_value(&change.after, |id| self.can_read_collection(id));
                } else if change.field == "relations" {
                    change.before = filter_relations_value(conn, self, &change.before)?;
                    change.after = filter_relations_value(conn, self, &change.after)?;
                }
                changes.push(change);
            }
            if had_changes && changes.is_empty() {
                continue;
            }
            filtered_history.push(MetadataRevisionEntry {
                revision: entry.revision,
                at: entry.at,
                source: entry.source,
                changes,
            });
        }
        view.history = filtered_history;
        Ok(())
    }

    pub fn filter_suggestions(
        &self,
        asset_id: &str,
        placement_path: &str,
        suggestions: Option<MachineSuggestions>,
    ) -> Option<MachineSuggestions> {
        let suggestions = suggestions?;
        if self.unrestricted {
            return Some(suggestions);
        }
        let semantic_ok = self.can_read_field(asset_id, placement_path, "machine_suggestions");
        let ocr_ok = self.can_read_field(asset_id, placement_path, "ocr");
        if !semantic_ok && !ocr_ok {
            return None;
        }
        Some(MachineSuggestions {
            semantic: if semantic_ok {
                suggestions.semantic
            } else {
                None
            },
            source: if semantic_ok {
                suggestions.source
            } else {
                None
            },
            ocr_frame_count: if ocr_ok {
                suggestions.ocr_frame_count
            } else {
                None
            },
        })
    }
}

fn filter_collection_value(value: &Value, keep: impl Fn(&str) -> bool) -> Value {
    match value.as_array() {
        Some(items) => Value::Array(
            items
                .iter()
                .filter(|item| item.as_str().is_some_and(&keep))
                .cloned()
                .collect(),
        ),
        None => value.clone(),
    }
}

fn filter_relations_value(
    conn: &Connection,
    scope: &AccessScope,
    value: &Value,
) -> Result<Value, ApiError> {
    match value {
        Value::Array(items) => {
            let mut visible = Vec::with_capacity(items.len());
            for item in items {
                if let Some(target) = item.get("asset_id").and_then(Value::as_str) {
                    if scope.can_read_asset_by_id(conn, target)? {
                        visible.push(item.clone());
                    }
                } else {
                    visible.push(item.clone());
                }
            }
            Ok(Value::Array(visible))
        }
        Value::Object(map) => {
            if let Some(target) = map.get("asset_id").and_then(Value::as_str)
                && !scope.can_read_asset_by_id(conn, target)?
            {
                return Ok(Value::Null);
            }
            Ok(value.clone())
        }
        _ => Ok(value.clone()),
    }
}

// ---------------------------------------------------------------------------
// Rule management (`admin.access.rule.*`)
// ---------------------------------------------------------------------------

fn actor_json(auth: &AuthContext) -> String {
    serde_json::to_string(&auth.actor_ref()).unwrap_or_else(|_| "{}".to_string())
}

pub fn rule_list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &["principal_kind", "principal_id"],
            "admin.access.rule.list params",
        )?;
        let parsed: AccessRuleListParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let mut sql = format!("SELECT {RULE_COLUMNS} FROM access_rules WHERE 1 = 1");
        let mut binds: Vec<String> = Vec::new();
        if let Some(kind) = parsed.principal_kind {
            sql.push_str(" AND principal_kind = ?");
            binds.push(principal_kind_as_str(kind).to_string());
        }
        if let Some(principal_id) = &parsed.principal_id {
            sql.push_str(" AND principal_id = ?");
            binds.push(principal_id.clone());
        }
        sql.push_str(" ORDER BY rule_id ASC");
        let mut statement =
            crate::storage::db::map_db("access rule list prepare", conn.prepare(&sql))?;
        let ids = statement
            .query_map(rusqlite::params_from_iter(binds), |row| {
                row.get::<_, String>(0)
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let ids = crate::storage::db::map_db("access rule list query", ids)?;
        let mut rules = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(rule) = load_rule_row(&conn, &id)? {
                rules.push(rule.view());
            }
        }
        let generation = crate::storage::store::access_generation(&conn)?;
        let result = AccessRuleListResult {
            rules,
            access_generation: generation,
        };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("access list encode", error))
    })();
    (result, false)
}

pub fn rule_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &["rule_id"],
            "admin.access.rule.get params",
        )?;
        let parsed: AccessRuleGetParams = crate::process::params::deserialize(values)?;
        if parsed.rule_id.is_empty() {
            return Err(
                crate::process::params::invalid_params("rule_id must not be empty")
                    .with_detail("field", "rule_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        let conn = state.db.lock();
        let Some(rule) = load_rule_row(&conn, &parsed.rule_id)? else {
            return Err(not_found());
        };
        serde_json::to_value(rule.view())
            .map_err(|error| crate::storage::db::internal_error("access rule encode", error))
    })();
    (result, false)
}

struct ValidatedRule {
    rule_id: Option<String>,
    expected_revision: Option<u64>,
    principal_kind: PrincipalKind,
    principal_id: String,
    effect: AccessEffect,
    resource_scope: AccessResourceScope,
    asset_ids: Vec<String>,
    placement_prefix: Option<String>,
    field_scope: AccessFieldScope,
    fields: Vec<String>,
    collection_scope: AccessCollectionScope,
    collection_ids: Vec<String>,
}

fn parse_id_list(
    value: Option<&Vec<String>>,
    field: &str,
    required: bool,
) -> Result<Vec<String>, ApiError> {
    let raw = match value {
        Some(list) if !list.is_empty() => list,
        _ if required => {
            return Err(invalid(
                format!("{field} must not be empty"),
                field,
                "missing_field",
            ));
        }
        _ => return Ok(Vec::new()),
    };
    if raw.len() > MAX_BATCH_ITEMS {
        return Err(invalid(
            format!("{field} exceeds maximum item count"),
            field,
            "batch_too_large",
        )
        .with_detail("max_items", MAX_BATCH_ITEMS));
    }
    let mut output = Vec::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 256 {
            return Err(invalid(
                format!("{field} entries must be 1-256 characters"),
                field,
                "invalid_value",
            ));
        }
        if !output.iter().any(|existing| existing == trimmed) {
            output.push(trimmed.to_string());
        }
    }
    Ok(output)
}

fn parse_rule_set(values: &Value) -> Result<ValidatedRule, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "rule_id",
            "expected_revision",
            "principal_kind",
            "principal_id",
            "effect",
            "resource_scope",
            "asset_ids",
            "placement_prefix",
            "field_scope",
            "fields",
            "collection_scope",
            "collection_ids",
        ],
        "admin.access.rule.set params",
    )?;
    let parsed: AccessRuleSetParams = crate::process::params::deserialize(values)?;
    let rule_id = match &parsed.rule_id {
        None => None,
        Some(id) => {
            let trimmed = id.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 128 {
                return Err(invalid(
                    "rule_id must be 1-128 characters",
                    "rule_id",
                    "invalid_value",
                ));
            }
            Some(trimmed.to_string())
        }
    };
    let principal_id = parsed.principal_id.trim().to_string();
    if principal_id.is_empty() || principal_id.chars().count() > 128 {
        return Err(invalid(
            "principal_id must be 1-128 characters",
            "principal_id",
            "invalid_value",
        ));
    }
    let (asset_ids, placement_prefix) = match parsed.resource_scope {
        AccessResourceScope::All => {
            if parsed.asset_ids.is_some() {
                return Err(invalid(
                    "asset_ids is only allowed with resource_scope=asset_ids",
                    "asset_ids",
                    "not_allowed",
                ));
            }
            if parsed.placement_prefix.is_some() {
                return Err(invalid(
                    "placement_prefix is only allowed with resource_scope=placement_prefix",
                    "placement_prefix",
                    "not_allowed",
                ));
            }
            (Vec::new(), None)
        }
        AccessResourceScope::AssetIds => {
            if parsed.placement_prefix.is_some() {
                return Err(invalid(
                    "placement_prefix is only allowed with resource_scope=placement_prefix",
                    "placement_prefix",
                    "not_allowed",
                ));
            }
            let mut ids = parse_id_list(parsed.asset_ids.as_ref(), "asset_ids", true)?;
            ids.sort();
            (ids, None)
        }
        AccessResourceScope::PlacementPrefix => {
            if parsed.asset_ids.is_some() {
                return Err(invalid(
                    "asset_ids is only allowed with resource_scope=asset_ids",
                    "asset_ids",
                    "not_allowed",
                ));
            }
            let Some(prefix) = &parsed.placement_prefix else {
                return Err(invalid(
                    "placement_prefix is required for placement_prefix scope",
                    "placement_prefix",
                    "missing_field",
                ));
            };
            crate::assets::placement::validate_placement_path(prefix, "placement_prefix")?;
            (Vec::new(), Some(prefix.clone()))
        }
    };
    let fields = match parsed.field_scope {
        AccessFieldScope::All => {
            if parsed.fields.is_some() {
                return Err(invalid(
                    "fields is only allowed with field_scope=names",
                    "fields",
                    "not_allowed",
                ));
            }
            Vec::new()
        }
        AccessFieldScope::Names => {
            let raw = match &parsed.fields {
                Some(list) if !list.is_empty() => list,
                _ => {
                    return Err(invalid(
                        "fields must not be empty for field_scope=names",
                        "fields",
                        "missing_field",
                    ));
                }
            };
            let mut fields = Vec::with_capacity(raw.len());
            for name in raw {
                if !ACCESS_FIELD_NAMES.contains(&name.as_str()) {
                    return Err(invalid(
                        format!("unknown access field `{name}`"),
                        "fields",
                        "unknown_field",
                    )
                    .with_detail("value", name.clone()));
                }
                if !fields.iter().any(|existing| existing == name) {
                    fields.push(name.clone());
                }
            }
            fields.sort();
            fields
        }
    };
    let collection_ids = match parsed.collection_scope {
        AccessCollectionScope::All => {
            if parsed.collection_ids.is_some() {
                return Err(invalid(
                    "collection_ids is only allowed with collection_scope=ids",
                    "collection_ids",
                    "not_allowed",
                ));
            }
            Vec::new()
        }
        AccessCollectionScope::Ids => {
            let mut ids = parse_id_list(parsed.collection_ids.as_ref(), "collection_ids", true)?;
            ids.sort();
            ids
        }
    };
    Ok(ValidatedRule {
        rule_id,
        expected_revision: parsed.expected_revision,
        principal_kind: parsed.principal_kind,
        principal_id,
        effect: parsed.effect,
        resource_scope: parsed.resource_scope,
        asset_ids,
        placement_prefix,
        field_scope: parsed.field_scope,
        fields,
        collection_scope: parsed.collection_scope,
        collection_ids,
    })
}

fn stale_rule_revision_error(current: &AccessRuleRow) -> ApiError {
    ApiError::new(ErrorCode::StaleRevision, "access rule revision changed").with_detail(
        "current",
        serde_json::to_value(current.view()).unwrap_or(Value::Null),
    )
}

pub fn rule_set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match rule_set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn rule_set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.access.rule.set";
    let parsed = parse_rule_set(values)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let updated_by_json = actor_json(auth);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let rule_id = parsed
        .rule_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let existing = load_rule_row(&tx, &rule_id)?;
    let created = existing.is_none();
    if let Some(current) = &existing {
        let Some(expected) = parsed.expected_revision else {
            return Err(invalid(
                "expected_revision is required when updating an existing rule",
                "expected_revision",
                "missing_field",
            ));
        };
        if expected != current.revision {
            return Err(stale_rule_revision_error(current));
        }
    }
    let resource_json = match parsed.resource_scope {
        AccessResourceScope::All => json!({}),
        AccessResourceScope::AssetIds => json!({ "asset_ids": parsed.asset_ids }),
        AccessResourceScope::PlacementPrefix => {
            json!({ "placement_prefix": parsed.placement_prefix })
        }
    };
    let resource_json_text = serde_json::to_string(&resource_json)
        .map_err(|error| crate::storage::db::internal_error("access resource encode", error))?;
    let fields_json = serde_json::to_string(&parsed.fields)
        .map_err(|error| crate::storage::db::internal_error("access fields encode", error))?;
    let collection_ids_json = serde_json::to_string(&parsed.collection_ids)
        .map_err(|error| crate::storage::db::internal_error("access collections encode", error))?;
    let unchanged = existing.as_ref().is_some_and(|current| {
        current.principal_kind == parsed.principal_kind
            && current.principal_id == parsed.principal_id
            && current.effect == parsed.effect
            && current.resource_scope == parsed.resource_scope
            && current.asset_ids == parsed.asset_ids
            && current.placement_prefix == parsed.placement_prefix
            && current.field_scope == parsed.field_scope
            && current.fields == parsed.fields
            && current.collection_scope == parsed.collection_scope
            && current.collection_ids == parsed.collection_ids
    });
    let (rule_view, access_generation, index_generation) = if unchanged {
        let current = existing.expect("existing rule");
        (
            current.view(),
            crate::storage::store::access_generation(&tx)?,
            crate::storage::store::index_generation(&tx)?,
        )
    } else {
        let revision = existing
            .as_ref()
            .map(|current| current.revision.saturating_add(1))
            .unwrap_or(1);
        if created {
            crate::storage::db::map_db(
                "access rule insert",
                tx.execute(
                    "INSERT INTO access_rules(
                        rule_id, principal_kind, principal_id, effect, resource_scope,
                        resource_json, field_scope, fields_json, collection_scope,
                        collection_ids_json, revision, created_at, updated_at, updated_by_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?11, ?12)",
                    params![
                        rule_id,
                        principal_kind_as_str(parsed.principal_kind),
                        parsed.principal_id,
                        parsed.effect.as_str(),
                        parsed.resource_scope.as_str(),
                        resource_json_text,
                        parsed.field_scope.as_str(),
                        fields_json,
                        parsed.collection_scope.as_str(),
                        collection_ids_json,
                        now_text,
                        updated_by_json,
                    ],
                ),
            )?;
        } else {
            crate::storage::db::map_db(
                "access rule update",
                tx.execute(
                    "UPDATE access_rules SET
                        principal_kind = ?1, principal_id = ?2, effect = ?3,
                        resource_scope = ?4, resource_json = ?5, field_scope = ?6,
                        fields_json = ?7, collection_scope = ?8, collection_ids_json = ?9,
                        revision = ?10, updated_at = ?11, updated_by_json = ?12
                     WHERE rule_id = ?13",
                    params![
                        principal_kind_as_str(parsed.principal_kind),
                        parsed.principal_id,
                        parsed.effect.as_str(),
                        parsed.resource_scope.as_str(),
                        resource_json_text,
                        parsed.field_scope.as_str(),
                        fields_json,
                        parsed.collection_scope.as_str(),
                        collection_ids_json,
                        revision as i64,
                        now_text,
                        updated_by_json,
                        rule_id,
                    ],
                ),
            )?;
        }
        let updated = load_rule_row(&tx, &rule_id)?.ok_or_else(|| {
            crate::storage::db::internal_error("access rule reload", "rule missing after write")
        })?;
        let resource = format!("access_rule:{rule_id}");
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
                    "rule_id": rule_id,
                    "created": created,
                    "previous": existing.as_ref().map(|rule| rule.view()),
                    "rule": updated.view(),
                    "access_generation": crate::storage::store::access_generation(&tx)? + 1,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::insert_event(
            &tx,
            EVENT_ACCESS_RULES_CHANGED,
            &now_text,
            &json!({
                "rule_id": rule_id,
                "principal_kind": principal_kind_as_str(updated.principal_kind),
                "principal_id": updated.principal_id,
                "effect": updated.effect.as_str(),
                "revision": updated.revision,
                "action": if created { "created" } else { "updated" },
            }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        let access_generation = crate::storage::store::bump_access_generation(&tx)?;
        let index_generation = crate::storage::store::bump_index_generation(&tx)?;
        (updated.view(), access_generation, index_generation)
    };
    let result = AccessRuleSetResult {
        rule: rule_view,
        created,
        access_generation,
        index_generation,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("access rule result encode", error))?;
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
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

pub fn rule_delete(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match rule_delete_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn rule_delete_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.access.rule.delete";
    crate::process::params::check_known_keys(
        values,
        &["rule_id", "expected_revision"],
        "admin.access.rule.delete params",
    )?;
    let parsed: AccessRuleDeleteParams = crate::process::params::deserialize(values)?;
    if parsed.rule_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("rule_id must not be empty")
                .with_detail("field", "rule_id")
                .with_detail("reason", "invalid_value"),
        );
    }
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
    let Some(current) = load_rule_row(&tx, &parsed.rule_id)? else {
        return Err(not_found());
    };
    if let Some(expected) = parsed.expected_revision
        && expected != current.revision
    {
        return Err(stale_rule_revision_error(&current));
    }
    crate::storage::db::map_db(
        "access rule delete",
        tx.execute(
            "DELETE FROM access_rules WHERE rule_id = ?1",
            params![parsed.rule_id],
        ),
    )?;
    let resource = format!("access_rule:{}", parsed.rule_id);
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
                "rule_id": parsed.rule_id,
                "deleted": current.view(),
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        EVENT_ACCESS_RULES_CHANGED,
        &now_text,
        &json!({
            "rule_id": parsed.rule_id,
            "principal_kind": principal_kind_as_str(current.principal_kind),
            "principal_id": current.principal_id,
            "action": "deleted",
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    let access_generation = crate::storage::store::bump_access_generation(&tx)?;
    let index_generation = crate::storage::store::bump_index_generation(&tx)?;
    let result = AccessRuleDeleteResult {
        rule_id: parsed.rule_id,
        deleted: true,
        access_generation,
        index_generation,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("access delete encode", error))?;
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
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}
