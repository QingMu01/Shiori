use super::*;

#[path = "../phase4_2_support/mod.rs"]
mod shared;

pub(crate) use shared::*;

pub(crate) fn provider_params(
    provider_id: &str,
    endpoint: &str,
    capabilities: Vec<TaskKind>,
    deployment: AnalysisProviderDeployment,
    local_capabilities: Vec<TaskKind>,
    shared_image_text_space: bool,
) -> SetAnalysisProviderParams {
    SetAnalysisProviderParams {
        provider_id: provider_id.to_string(),
        kind: AnalysisProviderKind::HttpJson,
        endpoint: endpoint.to_string(),
        model: "model".to_string(),
        version: "1".to_string(),
        capabilities,
        cost_cents_per_call: 1,
        api_key_env: None,
        enabled: Some(true),
        deployment,
        local_capabilities,
        shared_image_text_space,
    }
}

pub(crate) fn pause_scheduler(library: &std::path::Path) {
    let db = open_db(library);
    db.execute(
        "UPDATE analysis_settings SET timezone = 'invalid' WHERE id = 1",
        [],
    )
    .unwrap();
}
