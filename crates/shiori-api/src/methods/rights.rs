//! Rights facts (`assets.rights.get`, `admin.rights.*`, contract §8.56+).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::model::{BatchStatus, FieldSourceKind, PrincipalKind};

// ---------------------------------------------------------------------------
// Rights facts and independent access control (contract §8.56+)
// ---------------------------------------------------------------------------
/// Authoritative rights facts attached to an asset. Each field is stored as
/// an explicit known value or an explicit unknown value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsField {
    SourceCredential,
    LicenseScope,
    ValidFrom,
    ValidUntil,
    ResponsibleParty,
    ReviewStatus,
    Note,
}

impl RightsField {
    pub const ALL: [RightsField; 7] = [
        RightsField::SourceCredential,
        RightsField::LicenseScope,
        RightsField::ValidFrom,
        RightsField::ValidUntil,
        RightsField::ResponsibleParty,
        RightsField::ReviewStatus,
        RightsField::Note,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RightsField::SourceCredential => "source_credential",
            RightsField::LicenseScope => "license_scope",
            RightsField::ValidFrom => "valid_from",
            RightsField::ValidUntil => "valid_until",
            RightsField::ResponsibleParty => "responsible_party",
            RightsField::ReviewStatus => "review_status",
            RightsField::Note => "note",
        }
    }

    pub fn parse_text(text: &str) -> Option<Self> {
        match text {
            "source_credential" => Some(RightsField::SourceCredential),
            "license_scope" => Some(RightsField::LicenseScope),
            "valid_from" => Some(RightsField::ValidFrom),
            "valid_until" => Some(RightsField::ValidUntil),
            "responsible_party" => Some(RightsField::ResponsibleParty),
            "review_status" => Some(RightsField::ReviewStatus),
            "note" => Some(RightsField::Note),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsStatus {
    Valid,
    Expired,
    Unknown,
}

impl RightsStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RightsStatus::Valid => "valid",
            RightsStatus::Expired => "expired",
            RightsStatus::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsReviewStatus {
    Unknown,
    Unreviewed,
    Accepted,
    Rejected,
}

impl RightsReviewStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RightsReviewStatus::Unknown => "unknown",
            RightsReviewStatus::Unreviewed => "unreviewed",
            RightsReviewStatus::Accepted => "accepted",
            RightsReviewStatus::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsFieldValue {
    pub known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsSource {
    pub kind: FieldSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_kind: Option<PrincipalKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    pub written_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsFieldChange {
    pub field: String,
    pub before: RightsFieldValue,
    pub after: RightsFieldValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsHistoryEntry {
    pub revision: u64,
    pub at: String,
    pub source: RightsSource,
    #[serde(default)]
    pub changes: Vec<RightsFieldChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsView {
    pub asset_id: String,
    pub revision: u64,
    pub status: RightsStatus,
    #[serde(default)]
    pub fields: BTreeMap<String, RightsFieldValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_sources: BTreeMap<String, RightsSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<RightsHistoryEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RightsGetParams {
    pub asset_id: String,
    /// Omitted returns every field readable by the caller; an unreadable
    /// explicitly requested field returns `out_of_scope`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<RightsField>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_history: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsGetParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_history: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RightsFieldUpdate {
    pub known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsReviseParams {
    pub asset_id: String,
    pub expected_revision: u64,
    pub updates: BTreeMap<String, RightsFieldUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsBackfillItem {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    pub updates: BTreeMap<String, RightsFieldUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsBackfillParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    pub items: Vec<AdminRightsBackfillItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsBackfillItemStatus {
    Updated,
    WouldUpdate,
    Unchanged,
    WouldUnchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminRightsBackfillItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub status: RightsBackfillItemStatus,
    #[serde(default)]
    pub changed_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights: Option<RightsView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminRightsBackfillResult {
    pub dry_run: bool,
    #[serde(default)]
    pub atomic: bool,
    pub batch_id: String,
    pub status: BatchStatus,
    pub success_count: u32,
    pub failure_count: u32,
    pub items: Vec<AdminRightsBackfillItemResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsRevertParams {
    pub asset_id: String,
    pub expected_revision: u64,
    pub to_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<RightsField>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
