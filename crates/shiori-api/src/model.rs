//! Shared model DTOs used by Core API methods.
//!
//! Field names and JSON shapes are the contract in
//! `docs/contracts/core-api.md`; keep both in sync.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Registered asset classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetClass {
    StaticImage,
    FrameSequence,
    Document,
    TimedMedia,
    Model,
    Bundle,
    Opaque,
}

/// FrameMap modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStructureMode {
    Single,
    Grid,
    Explicit,
    Files,
    /// Non-frame assets (documents, bundles, opaque content, ...): an empty
    /// FrameMap with zero slots and no sequences.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameOrder {
    RowMajor,
    ColumnMajor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRole {
    Primary,
    Attachment,
    AtlasMetadata,
    Texture,
    Skeleton,
    Other,
    Manifest,
    Subtitle,
    Model,
    Material,
    Animation,
    Motion,
    Expression,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleState {
    Active,
    Trashed,
    Purged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleInfo {
    pub status: LifecycleState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_after: Option<String>,
}

impl LifecycleInfo {
    pub fn active() -> Self {
        Self {
            status: LifecycleState::Active,
            trashed_at: None,
            purge_after: None,
        }
    }
}

/// Logical placement path inside the library. Root is `/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub path: String,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            path: "/".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Compact description of the rule grid that generated normalized frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridSpec {
    pub columns: u32,
    pub rows: u32,
    pub origin: [i32; 2],
    pub cell: [u32; 2],
    pub gap: [u32; 2],
    pub order: FrameOrder,
}

pub(crate) fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

/// One normalized FrameMap slot, including confirmed empty slots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameView {
    pub key: String,
    pub index: u32,
    pub source_file: FileRole,
    /// 0-based occurrence of `source_file` among FileRefs with that role;
    /// omitted when zero for backward-compatible JSON.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_file_ordinal: u32,
    pub rect: Rect,
    pub empty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Point>,
}

impl FrameView {
    /// Untrimmed displayed frame size: `source_size` when present, otherwise
    /// the source rect with a 90-degree clockwise rotation applied.
    pub fn frame_size(&self) -> Size {
        if let Some(size) = self.source_size {
            return size;
        }
        if self.rotated.unwrap_or(false) {
            Size {
                width: self.rect.height,
                height: self.rect.width,
            }
        } else {
            Size {
                width: self.rect.width,
                height: self.rect.height,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameMapView {
    pub mode: FrameStructureMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<GridSpec>,
    pub frames: Vec<FrameView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SequenceView {
    pub name: String,
    pub frames: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_durations_ms: Option<Vec<u32>>,
    #[serde(rename = "loop")]
    pub loop_play: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Point>,
}

/// Facts derivable from the FrameMap and the default Sequence.
///
/// `playback_frame_count`, `fps` and `loop` are absent when the version has no
/// sequences (for example `single` static images); explicit search filters
/// exclude assets whose required fact is absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameStructureSummary {
    pub mode: FrameStructureMode,
    pub slot_count: u32,
    pub empty_slot_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_frame_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_durations_ms: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_duration_ms: Option<f64>,
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub loop_play: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sequence: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRefView {
    pub role: FileRole,
    /// 0-based occurrence of this role within the version; omitted when zero
    /// for backward-compatible JSON.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub ordinal: u32,
    pub name: String,
    pub mime: String,
    pub blob_sha256: String,
    pub size_bytes: u64,
    /// Package-relative path of this file inside the version package. New
    /// versions populate it; old rows may omit it and fall back to `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    /// Per-file technical facts. New versions populate this for every file
    /// ref; old versions omit it and fall back to the version-level facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub technical_facts: Option<TechnicalFacts>,
}

/// Facts computed from source bytes. They are authoritative and cannot be
/// modified by `metadata_write`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TechnicalFacts {
    pub mime: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub source_width: u32,
    pub source_height: u32,
    pub has_alpha_channel: bool,
    pub total_pixel_count: u64,
    pub transparent_pixel_count: u64,
    pub is_fully_opaque: bool,
}

/// Kind of an edge to another asset. `DerivedFrom` is reserved for the
/// save-as command and is rejected by `relations_add` until then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    VariantOf,
    AlternativeTo,
    References,
    DerivedFrom,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl RelationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RelationKind::VariantOf => "variant_of",
            RelationKind::AlternativeTo => "alternative_to",
            RelationKind::References => "references",
            RelationKind::DerivedFrom => "derived_from",
            RelationKind::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for RelationKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "variant_of" => RelationKind::VariantOf,
            "alternative_to" => RelationKind::AlternativeTo,
            "references" => RelationKind::References,
            "derived_from" => RelationKind::DerivedFrom,
            _ => RelationKind::Unknown,
        })
    }
}

/// Edge from one asset to another, unique by `(kind, asset_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationRef {
    pub kind: RelationKind,
    pub asset_id: String,
}

/// Review state of an authoritative field value. Values written by AI
/// sessions or by tag promotion start `unreviewed` until a human accepts
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Unreviewed,
    Accepted,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl ReviewStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewStatus::Unreviewed => "unreviewed",
            ReviewStatus::Accepted => "accepted",
            ReviewStatus::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for ReviewStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "unreviewed" => ReviewStatus::Unreviewed,
            "accepted" => ReviewStatus::Accepted,
            _ => ReviewStatus::Unknown,
        })
    }
}

/// Authoritative descriptive metadata fields. Absent scalar fields and empty
/// lists are both treated as "missing" for `missing_fields` filters.
/// `collections` holds collection IDs and only changes through
/// `collections.update`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applicable_scenes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub avoid_scenes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<RelationRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldSourceKind {
    Import,
    Ai,
    Human,
    Admin,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldSource {
    pub kind: FieldSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    pub written_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub based_on_version_id: Option<String>,
    /// Omitted on rows written before review tracking existed; Core fills the
    /// default for `kind` when loading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_status: Option<ReviewStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_id: Option<String>,
    /// Automation that produced the value (for example `tag_promotion`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promotion_batch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataChange {
    pub field: String,
    pub before: Value,
    pub after: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataRevisionEntry {
    pub revision: u64,
    pub at: String,
    pub source: FieldSource,
    pub changes: Vec<MetadataChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataView {
    pub revision: u64,
    pub fields: MetadataFields,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_sources: BTreeMap<String, FieldSource>,
    #[serde(default)]
    pub history: Vec<MetadataRevisionEntry>,
}

/// Writable metadata patch. `tags_add`/`tags_remove` and
/// `relations_add`/`relations_remove` are merged against the current sets.
/// Any other key (including `collections`, which only `collections.update`
/// changes) is captured in `unknown` so Core can report it as a per-item
/// `invalid_request` (unknown or read-only field).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MetadataPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applicable_scenes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avoid_scenes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags_add: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags_remove: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relations_add: Option<Vec<RelationRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relations_remove: Option<Vec<RelationRef>>,
    #[serde(flatten)]
    pub unknown: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Ai,
    Human,
    Admin,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorRef {
    pub kind: ActorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionOrigin {
    Import,
    ReplaceContent,
    Restore,
    StructureUpdate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionView {
    pub version_id: String,
    pub asset_id: String,
    pub version_number: u32,
    pub origin: VersionOrigin,
    pub created_at: String,
    pub created_by: ActorRef,
    pub file_refs: Vec<FileRefView>,
    pub technical_facts: TechnicalFacts,
    pub frame_map: FrameMapView,
    pub sequences: Vec<SequenceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sequence: Option<String>,
    pub frame_structure_summary: FrameStructureSummary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetView {
    pub asset_id: String,
    pub asset_class: AssetClass,
    pub lifecycle: LifecycleInfo,
    pub placement: Placement,
    pub current_version_id: String,
    pub selected_version_id: String,
    pub metadata_revision: u64,
    pub metadata: MetadataView,
    pub version: VersionView,
    /// Present only for assets created by `assets.save_as`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation: Option<AssetDerivationView>,
    pub created_at: String,
    pub updated_at: String,
}

/// Origin and processing specification of an asset created by `assets.save_as`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetDerivationView {
    pub source_asset_id: String,
    pub source_version_id: String,
    pub selection: Value,
    pub processor: ProcessorRef,
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_delivery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_delivery_item_index: Option<u32>,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityTier {
    ReadOnly,
    MetadataWrite,
    FullContentWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Active,
    Expired,
    Revoked,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionScope {
    pub library_id: String,
}

/// Reserved quota fields; all limits are optional and enforced by Core when
/// configured.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionQuota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_requests_per_minute: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_requests_per_day: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_batch_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_content_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub principal: PrincipalRef,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    pub tier: CapabilityTier,
    pub scope: SessionScope,
    pub status: SessionStatus,
    pub created_at: String,
    /// RFC 3339 timestamp; unlimited sessions use the far-future sentinel
    /// `9999-12-31T23:59:59Z` and set `never_expires = true`.
    pub expires_at: String,
    /// True when the session has no expiry (until revoked).
    #[serde(default, skip_serializing_if = "is_false")]
    pub never_expires: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    pub quota: SessionQuota,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    Ai,
    Human,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrincipalRef {
    pub kind: PrincipalKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub protocol_version: String,
    pub api_version: String,
    pub server_version: String,
    pub library_id: String,
    pub library_schema_version: u32,
    pub started_at: String,
    /// Core process identifier (optional compatibility extension).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Latest issued event sequence (optional compatibility extension).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_seq: Option<u64>,
    pub index_generation: u64,
    pub derived_paused: bool,
    pub supported_asset_classes: Vec<AssetClass>,
    pub supported_preview_kinds: Vec<PreviewKind>,
    pub max_request_bytes: u64,
    pub max_response_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminServerInfo {
    pub server: ServerInfo,
    pub runtime_dir: String,
    pub library_path: String,
    /// Tenant bound to this library/Core (contract §8.3; omitted when unset
    /// or when talking to an older Core build).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    /// Actual address of the optional data TCP listener when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_listen: Option<String>,
    /// Actual address of the optional admin TCP listener when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_listen: Option<String>,
}

/// Maximum library schema version understood by this build. Hub failover uses
/// it to reject a new Core serving a newer schema (contract §8.66).
pub const LATEST_LIBRARY_SCHEMA_VERSION: u32 = 23;

/// Exact rational number used by timed media sampling and track timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rational {
    pub num: u64,
    pub den: u64,
}

impl Rational {
    pub const fn new(num: u64, den: u64) -> Self {
        Self { num, den }
    }

    pub fn as_f64(self) -> f64 {
        if self.den == 0 {
            return 0.0;
        }
        self.num as f64 / self.den as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimedTrackKind {
    Video,
    Audio,
    Subtitle,
    Data,
}

impl TimedTrackKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TimedTrackKind::Video => "video",
            TimedTrackKind::Audio => "audio",
            TimedTrackKind::Subtitle => "subtitle",
            TimedTrackKind::Data => "data",
        }
    }
}

/// One probed media track bound to an immutable version. `time_base` is the
/// stream time base in seconds per tick and `start_pts` is the stream origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedTrackView {
    pub track_id: String,
    pub stream_index: u32,
    pub kind: TimedTrackKind,
    pub codec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec_tag: Option<String>,
    pub time_base: Rational,
    pub start_pts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_pts: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sar: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default)]
    pub metadata: Value,
}

/// Shared sampling specification for timed previews, timed export and timed
/// save-as. Targets are generated over the left-closed right-open range
/// `[start_ms, end_ms)` at `sample_rate_hz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimedSamplingSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub sample_rate_hz: Rational,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_fps: Option<Rational>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedTargetTime {
    pub index: u32,
    pub frame_key: String,
    pub target_time: Rational,
    pub target_time_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedToolRef {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedSamplingPlan {
    pub version_id: String,
    pub track_id: String,
    pub time_base: Rational,
    pub spec: TimedSamplingSpec,
    pub start_ms: u64,
    pub end_ms: u64,
    pub target_count: u32,
    pub targets: Vec<TimedTargetTime>,
    pub mapping_policy: String,
    pub extractor: ProcessorRef,
    pub tools: Vec<TimedToolRef>,
}

/// Optional timed-media extension attached to a preview manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedPreviewMeta {
    pub track_id: String,
    pub time_base: Rational,
    pub spec: TimedSamplingSpec,
    pub plan: TimedSamplingPlan,
    pub columns: u32,
    pub mapping_policy: String,
    pub extractor: ProcessorRef,
    pub tools: Vec<TimedToolRef>,
}

/// Selector controlling model preview rendering. Unsupported fields for the
/// resolved model family are rejected with `invalid_request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPreviewSelector {
    /// 3D orthographic views (`front`, `right`, `back`, `top`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub views: Option<Vec<String>>,
    /// Spine skin name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<String>,
    /// Spine animation name, or Live2D motion group name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<String>,
    /// Live2D expression name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    /// Spine animation sample time in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<PreviewBackground>,
    /// Cell width/height in pixels (16..=1024, default 256).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Sheet column count (1..=16); defaults depend on the model family.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
}

/// Optional model-preview extension attached to a preview manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelPreviewMeta {
    pub family: String,
    /// Renderer actually used for this manifest (primary or fallback).
    pub renderer: ProcessorRef,
    /// Primary family renderer, omitted for fallback-only manifests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_renderer: Option<ProcessorRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    /// Normalized selector after defaults were applied.
    pub selector: ModelPreviewSelector,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<crate::methods::ContentWarning>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    Frame,
    ContactSheet,
    Filmstrip,
    SlotOverlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewBackground {
    Checkerboard,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessorRef {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewFrame {
    /// Zero-based position in this preview's frame list.
    pub index: u32,
    /// One-based number drawn on the preview cell (`index + 1`).
    pub label: u32,
    pub frame_key: String,
    pub empty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<f64>,
    pub source_rect: Rect,
    pub preview_rect: Rect,
    pub fingerprint: String,
    pub pixel_sha256: String,
    /// Source FileRef role for this frame. New manifests populate it; old
    /// manifests omit it and default to `primary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<FileRole>,
    /// 0-based occurrence of `source_file` role; omitted when zero.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_file_ordinal: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Point>,
    /// Timed-media target time (milliseconds) and its exact rational value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_time: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_time_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_pts_ticks: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_pts_time_base: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode_index: Option<u32>,
}

/// Manifest of a rendered preview. `preview_id` is deterministic from the
/// cache key and is not a security token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewManifest {
    pub preview_id: String,
    pub kind: PreviewKind,
    pub asset_id: String,
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    pub background: PreviewBackground,
    pub width: u32,
    pub height: u32,
    pub processor: ProcessorRef,
    pub frames: Vec<PreviewFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed: Option<TimedPreviewMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelPreviewMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRef {
    pub preview_id: String,
    pub kind: PreviewKind,
    pub background: PreviewBackground,
    pub asset_id: String,
    pub version_id: String,
    /// Hint for `previews.read`: request a thumbnail bounded by this longest
    /// side. The manifest and `preview_id` remain the full preview identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InlinePreview {
    pub preview: PreviewManifest,
    pub mime: String,
    pub byte_length: u64,
    pub image_sha256: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessingState {
    Ready,
    Pending,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessingStatus {
    pub previews: ProcessingState,
    pub search_index: ProcessingState,
    pub derived_paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub event_type: String,
    pub at: String,
    #[serde(default)]
    pub data: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    Succeeded,
    Partial,
    Failed,
}

impl BatchStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            BatchStatus::Succeeded => "succeeded",
            BatchStatus::Partial => "partial",
            BatchStatus::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Partial,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::Succeeded => "succeeded",
            JobStatus::Partial => "partial",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobStatus::Succeeded | JobStatus::Partial | JobStatus::Failed | JobStatus::Cancelled
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    ImportCommit,
    AnalysisBatch,
    ExportAssets,
    SaveAs,
    MediaIndex,
    /// Forward-compatibility sentinel for kinds added by a newer Core.
    #[serde(other)]
    Unknown,
}

impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JobKind::ImportCommit => "import_commit",
            JobKind::AnalysisBatch => "analysis_batch",
            JobKind::ExportAssets => "export_assets",
            JobKind::SaveAs => "save_as",
            JobKind::MediaIndex => "media_index",
            JobKind::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobProgress {
    pub completed: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobOwner {
    pub kind: JobOwnerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOwnerKind {
    Admin,
    Session,
}

impl JobOwnerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JobOwnerKind::Admin => "admin",
            JobOwnerKind::Session => "session",
        }
    }
}
