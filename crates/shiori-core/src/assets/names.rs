//! Text <-> enum conversions for roles, asset classes, origins and lifecycle states.

use shiori_api::{AssetClass, FileRole, LifecycleState, VersionOrigin};

pub fn role_as_str(role: FileRole) -> &'static str {
    match role {
        FileRole::Primary => "primary",
        FileRole::Attachment => "attachment",
        FileRole::AtlasMetadata => "atlas_metadata",
        FileRole::Texture => "texture",
        FileRole::Skeleton => "skeleton",
        FileRole::Other => "other",
        FileRole::Manifest => "manifest",
        FileRole::Subtitle => "subtitle",
        FileRole::Model => "model",
        FileRole::Material => "material",
        FileRole::Animation => "animation",
        FileRole::Motion => "motion",
        FileRole::Expression => "expression",
    }
}

pub fn parse_role(value: &str) -> Option<FileRole> {
    match value {
        "primary" => Some(FileRole::Primary),
        "attachment" => Some(FileRole::Attachment),
        "atlas_metadata" => Some(FileRole::AtlasMetadata),
        "texture" => Some(FileRole::Texture),
        "skeleton" => Some(FileRole::Skeleton),
        "other" => Some(FileRole::Other),
        "manifest" => Some(FileRole::Manifest),
        "subtitle" => Some(FileRole::Subtitle),
        "model" => Some(FileRole::Model),
        "material" => Some(FileRole::Material),
        "animation" => Some(FileRole::Animation),
        "motion" => Some(FileRole::Motion),
        "expression" => Some(FileRole::Expression),
        _ => None,
    }
}

pub fn asset_class_as_str(class: AssetClass) -> &'static str {
    match class {
        AssetClass::StaticImage => "static_image",
        AssetClass::FrameSequence => "frame_sequence",
        AssetClass::Document => "document",
        AssetClass::TimedMedia => "timed_media",
        AssetClass::Model => "model",
        AssetClass::Bundle => "bundle",
        AssetClass::Opaque => "opaque",
    }
}

pub fn parse_asset_class(value: &str) -> Option<AssetClass> {
    match value {
        "static_image" => Some(AssetClass::StaticImage),
        "frame_sequence" => Some(AssetClass::FrameSequence),
        "document" => Some(AssetClass::Document),
        "timed_media" => Some(AssetClass::TimedMedia),
        "model" => Some(AssetClass::Model),
        "bundle" => Some(AssetClass::Bundle),
        "opaque" => Some(AssetClass::Opaque),
        _ => None,
    }
}

pub fn origin_as_str(origin: VersionOrigin) -> &'static str {
    match origin {
        VersionOrigin::Import => "import",
        VersionOrigin::ReplaceContent => "replace_content",
        VersionOrigin::Restore => "restore",
        VersionOrigin::StructureUpdate => "structure_update",
    }
}

pub fn parse_origin(value: &str) -> Option<VersionOrigin> {
    match value {
        "import" => Some(VersionOrigin::Import),
        "replace_content" => Some(VersionOrigin::ReplaceContent),
        "restore" => Some(VersionOrigin::Restore),
        "structure_update" => Some(VersionOrigin::StructureUpdate),
        _ => None,
    }
}

pub fn lifecycle_as_str(state: LifecycleState) -> &'static str {
    match state {
        LifecycleState::Active => "active",
        LifecycleState::Trashed => "trashed",
        LifecycleState::Purged => "purged",
    }
}

pub fn parse_lifecycle(value: &str) -> Option<LifecycleState> {
    match value {
        "active" => Some(LifecycleState::Active),
        "trashed" => Some(LifecycleState::Trashed),
        "purged" => Some(LifecycleState::Purged),
        _ => None,
    }
}
