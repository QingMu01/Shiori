//! Independent read access rules (`admin.access.rule.*`).

use serde::{Deserialize, Serialize};

use crate::model::{ActorRef, PrincipalKind};

// ---------------------------------------------------------------------------
// Independent access rules: admin.access.rule.*
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessEffect {
    Allow,
    Deny,
}

impl AccessEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessEffect::Allow => "allow",
            AccessEffect::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessResourceScope {
    All,
    AssetIds,
    PlacementPrefix,
}

impl AccessResourceScope {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessResourceScope::All => "all",
            AccessResourceScope::AssetIds => "asset_ids",
            AccessResourceScope::PlacementPrefix => "placement_prefix",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessFieldScope {
    All,
    Names,
}

impl AccessFieldScope {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessFieldScope::All => "all",
            AccessFieldScope::Names => "names",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessCollectionScope {
    All,
    Ids,
}

impl AccessCollectionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessCollectionScope::All => "all",
            AccessCollectionScope::Ids => "ids",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleView {
    pub rule_id: String,
    pub principal_kind: PrincipalKind,
    pub principal_id: String,
    pub effect: AccessEffect,
    pub resource_scope: AccessResourceScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_prefix: Option<String>,
    pub field_scope: AccessFieldScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    pub collection_scope: AccessCollectionScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collection_ids: Vec<String>,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    pub updated_by: ActorRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleGetParams {
    pub rule_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_kind: Option<PrincipalKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleListResult {
    pub rules: Vec<AccessRuleView>,
    pub access_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    pub principal_kind: PrincipalKind,
    pub principal_id: String,
    pub effect: AccessEffect,
    pub resource_scope: AccessResourceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_prefix: Option<String>,
    pub field_scope: AccessFieldScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    pub collection_scope: AccessCollectionScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleSetResult {
    pub rule: AccessRuleView,
    pub created: bool,
    pub access_generation: u64,
    pub index_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleDeleteParams {
    pub rule_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleDeleteResult {
    pub rule_id: String,
    pub deleted: bool,
    pub access_generation: u64,
    pub index_generation: u64,
}
