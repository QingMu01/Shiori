//! Session tokens, admin token helpers and the per-method capability matrix.

use sha2::{Digest, Sha256};
use shiori_api::{CapabilityTier, ErrorCode};

pub const ADMIN_TOKEN_BYTES: usize = 32;

pub fn generate_random_hex(bytes: usize) -> Result<String, getrandom::Error> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer)?;
    Ok(hex::encode(buffer))
}

pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    let digest = Sha256::digest(data.as_ref());
    hex::encode(digest)
}

pub fn session_token_for(session_id: &str, secret_hex: &str) -> String {
    format!("shiori_{session_id}_{secret_hex}")
}

/// Validates `shiori_<lowercase-uuid>_<64 lowercase hex>` and returns the session id.
pub fn parse_session_token(token: &str) -> Option<&str> {
    let rest = token.strip_prefix("shiori_")?;
    let (session_id, secret) = rest.split_once('_')?;
    let parsed = uuid::Uuid::parse_str(session_id).ok()?;
    if parsed.to_string() != session_id {
        return None;
    }
    if secret.len() != 64
        || !secret
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    Some(session_id)
}

pub fn tier_as_str(tier: CapabilityTier) -> &'static str {
    match tier {
        CapabilityTier::ReadOnly => "read_only",
        CapabilityTier::MetadataWrite => "metadata_write",
        CapabilityTier::FullContentWrite => "full_content_write",
    }
}

pub fn parse_tier(value: &str) -> Option<CapabilityTier> {
    match value {
        "read_only" => Some(CapabilityTier::ReadOnly),
        "metadata_write" => Some(CapabilityTier::MetadataWrite),
        "full_content_write" => Some(CapabilityTier::FullContentWrite),
        _ => None,
    }
}

pub fn tier_rank(tier: CapabilityTier) -> u8 {
    match tier {
        CapabilityTier::ReadOnly => 0,
        CapabilityTier::MetadataWrite => 1,
        CapabilityTier::FullContentWrite => 2,
    }
}

pub fn tier_allows(present: CapabilityTier, required: CapabilityTier) -> bool {
    tier_rank(present) >= tier_rank(required)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodSpec {
    pub admin_only: bool,
    pub required_tier: CapabilityTier,
    pub idempotent: bool,
}

impl MethodSpec {
    const fn admin(idempotent: bool) -> Self {
        Self {
            admin_only: true,
            required_tier: CapabilityTier::FullContentWrite,
            idempotent,
        }
    }

    const fn regular(required_tier: CapabilityTier, idempotent: bool) -> Self {
        Self {
            admin_only: false,
            required_tier,
            idempotent,
        }
    }
}

/// Capability matrix from `docs/contracts/core-api.md` §4. Methods that are
/// not implemented yet still appear here so tier and channel checks stay in
/// one place.
pub fn method_spec(method: &str) -> Option<MethodSpec> {
    let spec = match method {
        "server.info"
        | "session.info"
        | "session.open"
        | "session.capabilities"
        | "events.read"
        | "events.watch"
        | "assets.get"
        | "assets.search"
        | "assets.find_similar"
        | "facets.list"
        | "previews.get"
        | "previews.read"
        | "previews.timed"
        | "previews.model"
        | "content.read"
        | "content.formats"
        | "content.inspect"
        | "content.units"
        | "content.read_unit"
        | "content.preview"
        | "content.audition"
        | "jobs.get"
        | "jobs.list"
        | "jobs.cancel"
        | "collections.list"
        | "analysis.coverage"
        | "deliveries.list"
        | "deliveries.get"
        | "candidates.get"
        | "candidates.list"
        | "candidates.preview"
        | "assets.rights.get" => MethodSpec::regular(CapabilityTier::ReadOnly, false),
        "candidates.create" | "candidates.update" | "candidates.delete" => {
            MethodSpec::regular(CapabilityTier::ReadOnly, true)
        }
        "candidates.update_metadata" => MethodSpec::regular(CapabilityTier::MetadataWrite, true),
        "assets.export" => MethodSpec::regular(CapabilityTier::ReadOnly, true),
        "assets.update_metadata"
        | "assets.revert_metadata"
        | "assets.review_metadata"
        | "assets.merge_metadata"
        | "collections.update" => MethodSpec::regular(CapabilityTier::MetadataWrite, true),
        "assets.import.plan"
        | "assets.import.commit"
        | "assets.replace_content"
        | "assets.trash"
        | "assets.restore"
        | "assets.restore_version"
        | "assets.set_frame_structure"
        | "assets.merge_frame_structure"
        | "assets.move"
        | "assets.save_as" => MethodSpec::regular(CapabilityTier::FullContentWrite, true),
        "assets.frame_structure.detect" => {
            MethodSpec::regular(CapabilityTier::FullContentWrite, false)
        }
        "admin.server.info"
        | "admin.shutdown"
        | "admin.session.list"
        | "admin.import_root.list"
        | "admin.analysis.provider.list"
        | "admin.analysis.settings.get"
        | "admin.analysis.policy.get"
        | "admin.analysis.policy.list"
        | "admin.analysis.batch.preview"
        | "admin.analysis.usage"
        | "admin.analysis.capabilities"
        | "admin.analysis.switch.preview"
        | "admin.analysis.index.status"
        | "admin.analysis.index.compare"
        | "admin.field_policy.get"
        | "admin.field_policy.list"
        | "admin.tag_promotion.get"
        | "admin.tag_promotion.list"
        | "admin.controlled_terms.list"
        | "admin.audit.read"
        | "admin.upload_session.list"
        | "admin.retention.get"
        | "admin.trash.list"
        | "admin.backup.verify"
        | "admin.jobs.diagnose"
        | "admin.rights.get"
        | "admin.access.rule.get"
        | "admin.access.rule.list"
        | "admin.transfer.preflight"
        | "admin.transfer.status"
        | "admin.tenant.get"
        | "admin.tenant.stats"
        | "admin.search_service.get"
        | "admin.conflict_decisions.list" => MethodSpec::admin(false),
        "approval.request" => MethodSpec::regular(CapabilityTier::ReadOnly, true),
        "admin.approval.policy.get" | "admin.approval.list" | "admin.approval.get" => {
            MethodSpec::admin(false)
        }
        "admin.approval.policy.set"
        | "admin.approval.decide"
        | "admin.approval.execute"
        | "admin.approval.revoke" => MethodSpec::admin(true),
        "admin.session.issue" => MethodSpec::admin(false),
        "admin.session.refresh"
        | "admin.session.set_tier"
        | "admin.session.revoke"
        | "admin.import_root.add"
        | "admin.import_root.remove"
        | "admin.maintenance.gc"
        | "admin.maintenance.pause_derived"
        | "admin.maintenance.resume_derived"
        | "admin.maintenance.pause_index"
        | "admin.maintenance.resume_index"
        | "admin.maintenance.rebuild_index"
        | "admin.backup.create"
        | "admin.backup.restore"
        | "admin.analysis.provider.set"
        | "admin.analysis.provider.remove"
        | "admin.analysis.settings.set"
        | "admin.analysis.policy.set"
        | "admin.analysis.batch.submit"
        | "admin.analysis.switch.submit"
        | "admin.analysis.switch.activate"
        | "admin.analysis.switch.rollback"
        | "admin.field_policy.set"
        | "admin.tag_promotion.set"
        | "admin.tag_promotion.revert"
        | "admin.controlled_terms.set"
        | "admin.upload_session.create"
        | "admin.upload_session.put"
        | "admin.upload_session.seal"
        | "admin.upload_session.cancel"
        | "admin.retention.set"
        | "admin.retention.purge"
        | "admin.media_index.submit"
        | "admin.rights.revise"
        | "admin.rights.backfill"
        | "admin.rights.revert"
        | "admin.access.rule.set"
        | "admin.access.rule.delete"
        | "admin.transfer.export"
        | "admin.transfer.import"
        | "admin.transfer.finalize"
        | "admin.tenant.set"
        | "admin.tenant.ensure"
        | "admin.search_service.set"
        | "admin.search_service.sync" => MethodSpec::admin(true),
        _ => return None,
    };
    Some(spec)
}

/// Every method known to the capability matrix, used by `session.capabilities`
/// to enumerate the methods available to the current session.
pub const ALL_METHOD_NAMES: &[&str] = &[
    "server.info",
    "session.info",
    "session.open",
    "session.capabilities",
    "events.read",
    "events.watch",
    "assets.get",
    "assets.search",
    "assets.find_similar",
    "facets.list",
    "previews.get",
    "previews.read",
    "previews.timed",
    "previews.model",
    "content.read",
    "content.formats",
    "content.inspect",
    "content.units",
    "content.read_unit",
    "content.preview",
    "content.audition",
    "jobs.get",
    "jobs.list",
    "jobs.cancel",
    "assets.update_metadata",
    "assets.revert_metadata",
    "assets.review_metadata",
    "assets.merge_metadata",
    "collections.list",
    "collections.update",
    "candidates.create",
    "candidates.get",
    "candidates.update",
    "candidates.delete",
    "candidates.list",
    "candidates.preview",
    "candidates.update_metadata",
    "assets.import.plan",
    "assets.import.commit",
    "assets.replace_content",
    "assets.trash",
    "assets.restore",
    "assets.restore_version",
    "assets.set_frame_structure",
    "assets.merge_frame_structure",
    "assets.move",
    "assets.frame_structure.detect",
    "assets.export",
    "deliveries.list",
    "deliveries.get",
    "assets.save_as",
    "approval.request",
    "admin.approval.policy.get",
    "admin.approval.policy.set",
    "admin.approval.list",
    "admin.approval.get",
    "admin.approval.decide",
    "admin.approval.execute",
    "admin.approval.revoke",
    "admin.backup.create",
    "admin.backup.verify",
    "admin.backup.restore",
    "admin.maintenance.rebuild_index",
    "admin.jobs.diagnose",
    "admin.upload_session.create",
    "admin.upload_session.list",
    "admin.upload_session.put",
    "admin.upload_session.seal",
    "admin.upload_session.cancel",
    "admin.retention.get",
    "admin.retention.set",
    "admin.retention.purge",
    "admin.media_index.submit",
    "admin.trash.list",
    "analysis.coverage",
    "admin.analysis.provider.set",
    "admin.analysis.provider.list",
    "admin.analysis.provider.remove",
    "admin.analysis.settings.get",
    "admin.analysis.settings.set",
    "admin.analysis.policy.get",
    "admin.analysis.policy.list",
    "admin.analysis.policy.set",
    "admin.analysis.batch.preview",
    "admin.analysis.batch.submit",
    "admin.analysis.usage",
    "admin.analysis.capabilities",
    "admin.analysis.switch.preview",
    "admin.analysis.switch.submit",
    "admin.analysis.switch.activate",
    "admin.analysis.switch.rollback",
    "admin.analysis.index.status",
    "admin.analysis.index.compare",
    "admin.field_policy.get",
    "admin.field_policy.list",
    "admin.field_policy.set",
    "admin.tag_promotion.get",
    "admin.tag_promotion.set",
    "admin.tag_promotion.list",
    "admin.tag_promotion.revert",
    "admin.controlled_terms.list",
    "admin.controlled_terms.set",
    "admin.audit.read",
    "admin.maintenance.gc",
    "admin.maintenance.pause_derived",
    "admin.maintenance.resume_derived",
    "admin.maintenance.pause_index",
    "admin.maintenance.resume_index",
    "admin.server.info",
    "admin.shutdown",
    "admin.session.issue",
    "admin.session.list",
    "admin.session.refresh",
    "admin.session.set_tier",
    "admin.session.revoke",
    "admin.import_root.add",
    "admin.import_root.list",
    "admin.import_root.remove",
    "assets.rights.get",
    "admin.rights.get",
    "admin.rights.revise",
    "admin.rights.backfill",
    "admin.rights.revert",
    "admin.access.rule.get",
    "admin.access.rule.list",
    "admin.access.rule.set",
    "admin.access.rule.delete",
    "admin.transfer.preflight",
    "admin.transfer.export",
    "admin.transfer.import",
    "admin.transfer.finalize",
    "admin.transfer.status",
    "admin.tenant.get",
    "admin.tenant.set",
    "admin.tenant.ensure",
    "admin.tenant.stats",
    "admin.search_service.get",
    "admin.search_service.set",
    "admin.search_service.sync",
    "admin.conflict_decisions.list",
];

pub fn capability_error(
    required: CapabilityTier,
    present: CapabilityTier,
    method: &str,
) -> shiori_api::ApiError {
    shiori_api::ApiError::new(
        ErrorCode::CapabilityRequired,
        format!("{} capability required", tier_as_str(required)),
    )
    .with_detail("required_tier", tier_as_str(required))
    .with_detail("present_tier", tier_as_str(present))
    .with_detail("method", method)
}

pub fn admin_channel_error(method: &str) -> shiori_api::ApiError {
    shiori_api::ApiError::new(
        ErrorCode::CapabilityRequired,
        "admin methods require the admin channel",
    )
    .with_detail("required_channel", "admin")
    .with_detail("method", method)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_containment_is_linear() {
        assert!(tier_allows(
            CapabilityTier::ReadOnly,
            CapabilityTier::ReadOnly
        ));
        assert!(!tier_allows(
            CapabilityTier::ReadOnly,
            CapabilityTier::MetadataWrite
        ));
        assert!(tier_allows(
            CapabilityTier::MetadataWrite,
            CapabilityTier::ReadOnly
        ));
        assert!(tier_allows(
            CapabilityTier::MetadataWrite,
            CapabilityTier::MetadataWrite
        ));
        assert!(!tier_allows(
            CapabilityTier::MetadataWrite,
            CapabilityTier::FullContentWrite
        ));
        assert!(tier_allows(
            CapabilityTier::FullContentWrite,
            CapabilityTier::ReadOnly
        ));
        assert!(tier_allows(
            CapabilityTier::FullContentWrite,
            CapabilityTier::MetadataWrite
        ));
        assert!(tier_allows(
            CapabilityTier::FullContentWrite,
            CapabilityTier::FullContentWrite
        ));
    }

    #[test]
    fn matrix_covers_contract_methods() {
        for method in [
            "server.info",
            "session.info",
            "events.read",
            "assets.get",
            "assets.search",
            "facets.list",
            "previews.get",
            "previews.read",
            "content.read",
            "jobs.get",
            "jobs.list",
            "analysis.coverage",
        ] {
            let spec = method_spec(method).expect("read method must exist");
            assert!(!spec.admin_only);
            assert_eq!(spec.required_tier, CapabilityTier::ReadOnly);
        }
        for method in [
            "assets.update_metadata",
            "assets.revert_metadata",
            "assets.review_metadata",
        ] {
            let spec = method_spec(method).expect("metadata write method must exist");
            assert!(!spec.admin_only);
            assert_eq!(spec.required_tier, CapabilityTier::MetadataWrite);
            assert!(spec.idempotent);
        }
        for method in [
            "assets.import.plan",
            "assets.import.commit",
            "assets.replace_content",
            "assets.trash",
            "assets.restore",
        ] {
            assert_eq!(
                method_spec(method).unwrap().required_tier,
                CapabilityTier::FullContentWrite
            );
        }
        for method in [
            "admin.server.info",
            "admin.shutdown",
            "admin.session.issue",
            "admin.session.list",
            "admin.session.refresh",
            "admin.session.set_tier",
            "admin.session.revoke",
            "admin.import_root.add",
            "admin.import_root.list",
            "admin.import_root.remove",
            "admin.maintenance.gc",
            "admin.maintenance.pause_derived",
            "admin.maintenance.resume_derived",
            "admin.maintenance.pause_index",
            "admin.maintenance.resume_index",
            "admin.analysis.provider.set",
            "admin.analysis.provider.list",
            "admin.analysis.provider.remove",
            "admin.analysis.settings.get",
            "admin.analysis.settings.set",
            "admin.analysis.policy.get",
            "admin.analysis.policy.list",
            "admin.analysis.policy.set",
            "admin.analysis.batch.preview",
            "admin.analysis.batch.submit",
            "admin.analysis.usage",
            "admin.field_policy.get",
            "admin.field_policy.list",
            "admin.field_policy.set",
            "admin.tag_promotion.get",
            "admin.tag_promotion.set",
            "admin.tag_promotion.list",
            "admin.tag_promotion.revert",
            "admin.controlled_terms.list",
            "admin.controlled_terms.set",
            "admin.audit.read",
            "admin.upload_session.list",
            "admin.trash.list",
        ] {
            let spec = method_spec(method).expect("admin method must exist");
            assert!(spec.admin_only, "{method} must be admin-only");
        }
        for method in [
            "admin.field_policy.set",
            "admin.tag_promotion.set",
            "admin.tag_promotion.revert",
            "admin.controlled_terms.set",
        ] {
            assert!(
                method_spec(method).unwrap().idempotent,
                "{method} must accept idempotency keys"
            );
        }
        assert!(
            !method_spec("admin.audit.read").unwrap().idempotent,
            "audit reads are read-only and ignore idempotency keys"
        );
        assert!(method_spec("admin.unknown").is_none());
        assert!(method_spec("assets.unknown").is_none());
    }

    #[test]
    fn channel_and_capability_error_details() {
        let denied = admin_channel_error("admin.session.list");
        assert_eq!(denied.code, ErrorCode::CapabilityRequired);
        assert_eq!(
            denied
                .details
                .get("required_channel")
                .and_then(|v| v.as_str()),
            Some("admin")
        );
        assert_eq!(
            denied.details.get("method").and_then(|v| v.as_str()),
            Some("admin.session.list")
        );
        let tier = capability_error(
            CapabilityTier::FullContentWrite,
            CapabilityTier::ReadOnly,
            "assets.trash",
        );
        assert_eq!(tier.code, ErrorCode::CapabilityRequired);
        assert_eq!(
            tier.details.get("required_tier").and_then(|v| v.as_str()),
            Some("full_content_write")
        );
        assert_eq!(
            tier.details.get("present_tier").and_then(|v| v.as_str()),
            Some("read_only")
        );
    }

    #[test]
    fn session_token_format() {
        let id = "018f4c2a-0000-7000-8000-0000000000aa";
        let secret = "0123456789abcdef".repeat(4);
        let token = session_token_for(id, &secret);
        assert_eq!(parse_session_token(&token), Some(id));
        assert!(parse_session_token(&format!("shiori_{id}_zzzz")).is_none());
        assert!(parse_session_token("shiori_not-a-uuid_00").is_none());
        assert!(parse_session_token(&format!("shiori_{}_", id.to_uppercase())).is_none());
    }
}
