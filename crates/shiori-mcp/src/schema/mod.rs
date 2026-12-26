//! MCP tool schemas (docs/contracts/mcp.md §3) and strict argument validation.
//!
//! `defs` lists every tool with its minimum capability tier and input schema,
//! `fragments` holds schema pieces shared by several tools, `validate` checks
//! arguments against a schema and `validate_tools` adds the per-tool rules a
//! schema cannot express.

mod defs;
mod fragments;
mod validate;
mod validate_tools;

use serde_json::Value;
use shiori_api::CapabilityTier;

pub use self::defs::tool_defs;
pub use self::validate::validate_tool_arguments;

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub min_tier: CapabilityTier,
    pub input_schema: Value,
}

pub fn tier_allows(min_tier: CapabilityTier, tier: CapabilityTier) -> bool {
    match min_tier {
        CapabilityTier::ReadOnly => true,
        CapabilityTier::MetadataWrite => matches!(
            tier,
            CapabilityTier::MetadataWrite | CapabilityTier::FullContentWrite
        ),
        CapabilityTier::FullContentWrite => matches!(tier, CapabilityTier::FullContentWrite),
    }
}

pub fn tool_schema(name: &str) -> Option<Value> {
    tool_defs()
        .into_iter()
        .find(|definition| definition.name == name)
        .map(|definition| definition.input_schema)
}

pub fn visible_tool_names(tier: CapabilityTier) -> Vec<&'static str> {
    tool_defs()
        .into_iter()
        .filter(|definition| tier_allows(definition.min_tier, tier))
        .map(|definition| definition.name)
        .collect()
}
