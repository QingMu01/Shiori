//! Hub tenant management: list/get tenant configuration and enforce per-tenant
//! quotas (`tenant_quotas` in hub state).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::Hub;
use crate::error::HubError;
use crate::state::{HubState, TenantQuota, push_audit_for_tenant};

pub fn validate_tenant_id(raw: &str) -> Result<String, HubError> {
    let valid = !raw.is_empty()
        && raw.chars().count() <= shiori_api::MAX_TENANT_ID_CHARS
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if !valid {
        return Err(HubError::new(
            "invalid_request",
            "tenant_id must be 1-64 characters of A-Za-z0-9._-",
        )
        .with_detail("field", "tenant_id")
        .with_detail("reason", "invalid_tenant_id"));
    }
    Ok(raw.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantSummary {
    pub tenant_id: String,
    pub libraries: u32,
    pub quota: TenantQuota,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantListResult {
    pub tenants: Vec<TenantSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantGetResult {
    pub tenant_id: String,
    pub libraries: u32,
    pub quota: TenantQuota,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantSetQuotaResult {
    pub tenant_id: String,
    pub quota: TenantQuota,
}

pub fn tenant_library_count(state: &HubState, tenant: &str) -> u32 {
    state
        .libraries
        .iter()
        .filter(|library| library.tenant_id_or_default() == tenant)
        .count() as u32
}

pub fn tenant_quota(state: &HubState, tenant: &str) -> TenantQuota {
    state.tenant_quotas.get(tenant).cloned().unwrap_or_default()
}

fn sum_tenant_summary(state: &HubState, tenant: &str) -> TenantSummary {
    TenantSummary {
        tenant_id: tenant.to_string(),
        libraries: tenant_library_count(state, tenant),
        quota: tenant_quota(state, tenant),
    }
}

impl Hub {
    /// Lists tenants. By default only the current tenant is visible; `all`
    /// exposes management metadata for every configured tenant.
    pub fn tenant_list(&self, all: bool) -> Result<TenantListResult, HubError> {
        let state = self.load_state()?;
        if !all {
            return Ok(TenantListResult {
                tenants: vec![sum_tenant_summary(&state, &self.tenant_id)],
            });
        }
        let mut ids: BTreeSet<String> = state
            .libraries
            .iter()
            .map(|library| library.tenant_id_or_default().to_string())
            .collect();
        ids.extend(state.tenant_quotas.keys().cloned());
        ids.insert(crate::state::default_tenant_id());
        let tenants = ids
            .into_iter()
            .map(|tenant| sum_tenant_summary(&state, &tenant))
            .collect();
        Ok(TenantListResult { tenants })
    }

    pub fn tenant_get(&self) -> Result<TenantGetResult, HubError> {
        let state = self.load_state()?;
        Ok(TenantGetResult {
            tenant_id: self.tenant_id.clone(),
            libraries: tenant_library_count(&state, &self.tenant_id),
            quota: tenant_quota(&state, &self.tenant_id),
        })
    }

    pub fn tenant_set_quota(&self, quota: TenantQuota) -> Result<TenantSetQuotaResult, HubError> {
        if let Some(limit) = quota.max_libraries
            && limit == 0
        {
            return Err(
                HubError::new("invalid_request", "max_libraries must be greater than 0")
                    .with_detail("field", "max_libraries")
                    .with_detail("reason", "out_of_range"),
            );
        }
        let tenant = self.tenant_id.clone();
        let quota_clone = quota.clone();
        self.update_state(|state| {
            state
                .tenant_quotas
                .insert(tenant.clone(), quota_clone.clone());
            push_audit_for_tenant(
                state,
                &tenant,
                "tenant.set_quota",
                json!({
                    "tenant_id": tenant,
                    "quota": {
                        "max_libraries": quota_clone.max_libraries,
                        "max_transfer_bytes": quota_clone.max_transfer_bytes,
                    },
                }),
            );
            Ok(())
        })?;
        Ok(TenantSetQuotaResult {
            tenant_id: tenant,
            quota,
        })
    }
}
