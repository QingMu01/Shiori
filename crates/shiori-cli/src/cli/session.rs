//! `shiori session issue|list|refresh|set-tier|revoke` and `shiori capabilities`.

use std::path::Path;

use shiori_api::{
    AssetClass, CapabilityTier, IssueSessionParams, PreviewBackground, PreviewKind, PrincipalKind,
    PrincipalRef, RefreshSessionParams, RevokeSessionParams, SessionListParams, SessionStatus,
    SetTierParams,
};

use super::{CliError, admin_client, client_error_message, print_json};

pub(crate) struct IssueArgs {
    pub(crate) subject: String,
    pub(crate) adapter: String,
    pub(crate) client: Option<String>,
    pub(crate) tier: String,
    pub(crate) ttl_seconds: Option<u64>,
    pub(crate) label: Option<String>,
    pub(crate) principal_kind: String,
}

fn parse_tier(text: &str) -> Result<CapabilityTier, CliError> {
    match text {
        "read_only" => Ok(CapabilityTier::ReadOnly),
        "metadata_write" => Ok(CapabilityTier::MetadataWrite),
        "full_content_write" => Ok(CapabilityTier::FullContentWrite),
        other => Err(CliError::with_code(
            format!(
                "invalid tier `{other}` (expected read_only, metadata_write or full_content_write)"
            ),
            2,
        )),
    }
}

fn capability_tier_name(tier: CapabilityTier) -> &'static str {
    match tier {
        CapabilityTier::ReadOnly => "read_only",
        CapabilityTier::MetadataWrite => "metadata_write",
        CapabilityTier::FullContentWrite => "full_content_write",
    }
}

fn session_status_name(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Active => "active",
        SessionStatus::Expired => "expired",
        SessionStatus::Revoked => "revoked",
    }
}

fn session_expiry_text(session: &shiori_api::SessionInfo) -> &str {
    if session.never_expires {
        "unlimited"
    } else {
        session.expires_at.as_str()
    }
}

pub(crate) fn asset_class_name(class: AssetClass) -> &'static str {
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

pub(crate) fn preview_kind_name(kind: PreviewKind) -> &'static str {
    match kind {
        PreviewKind::Frame => "frame",
        PreviewKind::ContactSheet => "contact_sheet",
        PreviewKind::Filmstrip => "filmstrip",
        PreviewKind::SlotOverlay => "slot_overlay",
    }
}

pub(crate) fn preview_background_name(background: PreviewBackground) -> &'static str {
    match background {
        PreviewBackground::Checkerboard => "checkerboard",
        PreviewBackground::Light => "light",
        PreviewBackground::Dark => "dark",
    }
}

pub(crate) fn parse_principal_kind(text: &str) -> Result<PrincipalKind, CliError> {
    match text {
        "ai" => Ok(PrincipalKind::Ai),
        "human" => Ok(PrincipalKind::Human),
        other => Err(CliError::with_code(
            format!("invalid principal kind `{other}` (expected ai or human)"),
            2,
        )),
    }
}

pub(crate) fn cmd_session_issue(
    runtime_dir: &Path,
    json_output: bool,
    args: IssueArgs,
) -> Result<(), CliError> {
    let tier = parse_tier(&args.tier)?;
    let kind = parse_principal_kind(&args.principal_kind)?;
    let params = IssueSessionParams {
        principal: PrincipalRef {
            kind,
            id: args.subject,
            display_name: args.label,
        },
        adapter: args.adapter,
        client_name: args.client,
        tier: Some(tier),
        scope: None,
        ttl_seconds: args.ttl_seconds,
        quota: None,
    };
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .admin_session_issue(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!("Session issued: {}", result.session.session_id);
        println!("Principal: {}", result.session.principal.id);
        println!("Tier: {}", capability_tier_name(result.session.tier));
        println!("Expires: {}", session_expiry_text(&result.session));
        println!();
        println!("Token (shown once, copy it now):");
        println!("{}", result.token);
    }
    Ok(())
}

pub(crate) fn cmd_session_list(
    runtime_dir: &Path,
    json_output: bool,
    exclude_revoked: bool,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let params = SessionListParams {
        include_revoked: if exclude_revoked { Some(false) } else { None },
    };
    let result = client
        .admin_session_list(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if result.sessions.is_empty() {
        println!("No sessions");
    } else {
        for session in result.sessions {
            println!(
                "{}  {}  {}  {}  {}  expires {}",
                session.session_id,
                session_status_name(session.status),
                capability_tier_name(session.tier),
                session.adapter,
                session.principal.id,
                session_expiry_text(&session)
            );
        }
    }
    Ok(())
}

pub(crate) fn cmd_session_refresh(
    runtime_dir: &Path,
    json_output: bool,
    session_id: String,
    ttl_seconds: Option<u64>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let params = RefreshSessionParams {
        session_id,
        ttl_seconds,
    };
    let result = client
        .admin_session_refresh(&params, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!(
            "Session {} expires {}",
            result.session.session_id,
            session_expiry_text(&result.session)
        );
    }
    Ok(())
}

pub(crate) fn cmd_session_set_tier(
    runtime_dir: &Path,
    json_output: bool,
    session_id: String,
    tier: String,
) -> Result<(), CliError> {
    let tier = parse_tier(&tier)?;
    let mut client = admin_client(runtime_dir)?;
    let params = SetTierParams { session_id, tier };
    let result = client
        .admin_session_set_tier(&params, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!(
            "Session {} tier changed to {}",
            result.session.session_id,
            capability_tier_name(result.session.tier)
        );
    }
    Ok(())
}

pub(crate) fn cmd_session_revoke(
    runtime_dir: &Path,
    json_output: bool,
    session_id: String,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let params = RevokeSessionParams { session_id };
    let result = client
        .admin_session_revoke(&params, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!(
            "Session {} revoked at {}",
            result.session_id, result.revoked_at
        );
    }
    Ok(())
}

pub(crate) fn cmd_capabilities(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let capabilities = client
        .session_capabilities()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&capabilities)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
        return Ok(());
    }
    let tier = capabilities
        .effective_tier
        .map(capability_tier_name)
        .unwrap_or("admin");
    println!("Admin channel: {}", capabilities.is_admin);
    println!(
        "Principal: {}:{}",
        serde_json::to_value(capabilities.principal.kind)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        capabilities.principal.id
    );
    println!("Effective tier: {tier}");
    println!("Library: {}", capabilities.library_id);
    if let Some(session) = &capabilities.session {
        println!(
            "Session: {} status={} expires={}",
            session.session_id,
            session_status_name(session.status),
            session_expiry_text(session)
        );
    }
    println!(
        "Job scope: view={} cancel={}",
        serde_json::to_value(capabilities.job_scope.view)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        serde_json::to_value(capabilities.job_scope.cancel)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default()
    );
    println!(
        "Candidate sets: max_sets={} capacity={}..{} default_capacity={} ttl_seconds={}..{} default_ttl_seconds={}",
        capabilities.candidate_sets.max_sets,
        capabilities.candidate_sets.min_capacity,
        capabilities.candidate_sets.max_capacity,
        capabilities.candidate_sets.default_capacity,
        capabilities.candidate_sets.min_ttl_seconds,
        capabilities.candidate_sets.max_ttl_seconds,
        capabilities.candidate_sets.default_ttl_seconds
    );
    println!("Allowed methods: {}", capabilities.allowed_methods.len());
    Ok(())
}
