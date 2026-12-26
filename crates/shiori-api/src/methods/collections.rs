//! `collections.list` / `collections.update`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;
use crate::model::BatchStatus;

// ---------------------------------------------------------------------------
// collections.list / collections.update
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionsListParams {
    /// Omitted lists every collection; unknown IDs are ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionView {
    pub collection_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub revision: u64,
    /// Counts `active` members only.
    pub member_count: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionsListResult {
    pub collections: Vec<CollectionView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionOperationKind {
    Create,
    Rename,
    Delete,
    AddMembers,
    RemoveMembers,
}

/// One `collections.update` operation, discriminated by `op`. Serde cannot
/// combine an internally tagged enum with `deny_unknown_fields`, so the
/// manual `Deserialize` rejects keys foreign to the op before delegating to
/// the derived decoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "op", rename_all = "snake_case")]
pub enum CollectionOperation {
    Create {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Rename {
        collection_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Delete {
        collection_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    AddMembers {
        collection_id: String,
        asset_ids: Vec<String>,
    },
    RemoveMembers {
        collection_id: String,
        asset_ids: Vec<String>,
    },
}

impl CollectionOperation {
    /// The `op` tag without the payload, as echoed in each result item.
    pub fn kind(&self) -> CollectionOperationKind {
        match self {
            CollectionOperation::Create { .. } => CollectionOperationKind::Create,
            CollectionOperation::Rename { .. } => CollectionOperationKind::Rename,
            CollectionOperation::Delete { .. } => CollectionOperationKind::Delete,
            CollectionOperation::AddMembers { .. } => CollectionOperationKind::AddMembers,
            CollectionOperation::RemoveMembers { .. } => CollectionOperationKind::RemoveMembers,
        }
    }

    /// Keys accepted next to `op`; `None` for an unknown op.
    fn accepted_keys(op: &str) -> Option<&'static [&'static str]> {
        match op {
            "create" => Some(&["name", "description"]),
            "rename" => Some(&["collection_id", "expected_revision", "name", "description"]),
            "delete" => Some(&["collection_id", "expected_revision"]),
            "add_members" | "remove_members" => Some(&["collection_id", "asset_ids"]),
            _ => None,
        }
    }
}

impl Serialize for CollectionOperation {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        CollectionOperation::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for CollectionOperation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        reject_foreign_operation_keys(&value).map_err(serde::de::Error::custom)?;
        CollectionOperation::deserialize(value).map_err(serde::de::Error::custom)
    }
}

fn reject_foreign_operation_keys(value: &Value) -> Result<(), String> {
    let Some(operation) = value.as_object() else {
        return Err("collection operation must be an object".to_string());
    };
    let op = operation
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing field `op`".to_string())?;
    let accepted =
        CollectionOperation::accepted_keys(op).ok_or_else(|| format!("unknown variant `{op}`"))?;
    for key in operation.keys().filter(|key| key.as_str() != "op") {
        if !accepted.contains(&key.as_str()) {
            let expected = accepted
                .iter()
                .map(|key| format!("`{key}`"))
                .chain(std::iter::once("`op`".to_string()))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!("unknown field `{key}`, expected one of {expected}"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionOperationStatus {
    Applied,
    Partial,
    Unchanged,
    WouldApply,
    WouldUnchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionMemberFailure {
    pub asset_id: String,
    pub error: ApiError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionOperationResult {
    pub index: u32,
    pub op: CollectionOperationKind,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    pub status: CollectionOperationStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<CollectionMemberFailure>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionsUpdateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    pub operations: Vec<CollectionOperation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionsUpdateResult {
    pub dry_run: bool,
    #[serde(default)]
    pub atomic: bool,
    pub status: BatchStatus,
    pub success_count: u32,
    pub failure_count: u32,
    pub operations: Vec<CollectionOperationResult>,
}
