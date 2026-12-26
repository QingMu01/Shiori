//! Transfer package format (`transfer.json`, schema version 1).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use shiori_api::{
    ActorRef, AssetClass, AssetDerivationView, LifecycleState, MetadataView, Placement,
    RelationRef, RightsFieldChange, RightsFieldValue, RightsSource, SequenceView, TechnicalFacts,
    VersionOrigin,
};

// ---------------------------------------------------------------------------
// Package format
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PackageFileRef {
    pub(super) role: shiori_api::FileRole,
    pub(super) ordinal: u32,
    pub(super) position: u32,
    pub(super) name: String,
    pub(super) mime: String,
    pub(super) blob_sha256: String,
    pub(super) size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) technical_facts: Option<TechnicalFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) relative_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PackageVersion {
    pub(super) version_id: String,
    pub(super) version_number: u32,
    pub(super) origin: VersionOrigin,
    pub(super) created_at: String,
    pub(super) created_by: ActorRef,
    pub(super) technical_facts: TechnicalFacts,
    pub(super) frame_map: shiori_api::FrameMapView,
    pub(super) sequences: Vec<SequenceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) default_sequence: Option<String>,
    pub(super) summary: shiori_api::FrameStructureSummary,
    pub(super) file_refs: Vec<PackageFileRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PackageCollection {
    pub(super) collection_id: String,
    pub(super) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<String>,
    pub(super) revision: u64,
    pub(super) created_at: String,
    pub(super) updated_at: String,
    pub(super) created_by: ActorRef,
    pub(super) added_at: String,
    pub(super) added_by: ActorRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PackageRightsHistory {
    pub(super) revision: u64,
    pub(super) at: String,
    pub(super) source: RightsSource,
    #[serde(default)]
    pub(super) changes: Vec<RightsFieldChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) batch_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PackageRights {
    pub(super) revision: u64,
    pub(super) updated_at: String,
    pub(super) updated_by: ActorRef,
    pub(super) fields: BTreeMap<String, RightsFieldValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) valid_from_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) valid_until_epoch: Option<i64>,
    pub(super) history: Vec<PackageRightsHistory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PackageAsset {
    pub(super) placement: Placement,
    pub(super) lifecycle: LifecycleState,
    pub(super) created_at: String,
    pub(super) updated_at: String,
    pub(super) created_by: ActorRef,
    pub(super) metadata: MetadataView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) derivation: Option<AssetDerivationView>,
    pub(super) relations: Vec<RelationRef>,
    pub(super) collections: Vec<PackageCollection>,
    pub(super) rights: PackageRights,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TransferManifest {
    pub(super) schema_version: u32,
    pub(super) transfer_id: String,
    pub(super) source_library_id: String,
    pub(super) target_library_id: String,
    pub(super) asset_id: String,
    pub(super) asset_class: AssetClass,
    pub(super) exported_at: String,
    pub(super) source_version_id: String,
    pub(super) metadata_revision: u64,
    pub(super) package_digest: String,
    pub(super) asset: PackageAsset,
    pub(super) versions: Vec<PackageVersion>,
}
