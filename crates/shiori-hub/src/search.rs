//! Cross-library search, deterministic RRF merge, content deduplication,
//! cursor pagination bound to index generations, and routed reads.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, AssetGetRequest, AssetView, AssetsGetParams, AssetsGetResult, ContentInspectParams,
    ContentInspectResult, ContentReadParams, ContentReadResult, FileRole, MAX_SEARCH_LIMIT,
    PreviewManifest, PreviewReadParams, PreviewReadResult, PreviewsGetParams, PrincipalRef,
    SearchCard, SearchFilters, SearchParams, SearchPreviewRequest, SearchResult, SearchResultLevel,
};

use crate::Hub;
use crate::error::{HubError, core_client_error};
use crate::library::resolve_library_for_tenant;
use crate::session::open_data_session;
use crate::state::{HubState, LibraryRecord, LibraryRef, WorkspaceRecord};
use crate::workspace::find_workspace_index;

const RRF_K: f64 = 60.0;
const MAX_LIBRARY_PAGES: usize = 10;
const ASSETS_GET_BATCH: usize = 80;
const DEFAULT_HUB_LIMIT: u32 = 10;
const MAX_HUB_LIMIT: u32 = 50;
const CURSOR_VERSION: u64 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HubSearchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default)]
    pub filters: SearchFilters,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Library aliases or IDs; omitted/empty selects every registered library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub libraries: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<PrincipalRef>,
    /// Optional preview request forwarded to each Core search; results then
    /// carry `preview_ref` (and optional inline preview bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<SearchPreviewRequest>,
    /// Result granularity: asset cards (default) or per-frame cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_level: Option<SearchResultLevel>,
}

impl HubSearchParams {
    pub fn effective_result_level(&self) -> SearchResultLevel {
        self.result_level.unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubDuplicateSource {
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
    pub asset_id: String,
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub rank: u32,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubSearchCard {
    #[serde(flatten)]
    pub card: SearchCard,
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
    #[serde(default)]
    pub duplicate_sources: Vec<HubDuplicateSource>,
    pub rank: u32,
    pub score: f64,
    #[serde(default)]
    pub shared_version_id: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubLibraryCoverage {
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
    pub online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubCoverage {
    pub requested: u32,
    pub online: u32,
    pub offline: u32,
    pub partial: bool,
    pub libraries: Vec<HubLibraryCoverage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubIndexGeneration {
    pub library_id: String,
    pub library_alias: String,
    pub index_generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubSearchResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    pub filters: SearchFilters,
    pub items: Vec<HubSearchCard>,
    pub coverage: HubCoverage,
    pub index_generations: BTreeMap<String, u64>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub truncated: bool,
    #[serde(default)]
    pub truncation_reasons: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubAssetGetResult {
    #[serde(flatten)]
    pub result: AssetsGetResult,
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubPreviewGetResult {
    #[serde(flatten)]
    pub result: PreviewManifest,
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubPreviewReadResult {
    #[serde(flatten)]
    pub result: PreviewReadResult,
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubContentReadResult {
    #[serde(flatten)]
    pub result: ContentReadResult,
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubContentInspectResult {
    #[serde(flatten)]
    pub result: ContentInspectResult,
    pub library_id: String,
    pub library_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
}

struct LibraryHit {
    library: LibraryRef,
    card: SearchCard,
    rank: u32,
    score: f64,
    fingerprint: String,
}

struct LibraryOutcome {
    library: LibraryRecord,
    online: bool,
    index_generation: Option<u64>,
    error_code: Option<String>,
    error: Option<String>,
    hits: Vec<LibraryHit>,
    capped: bool,
    notes: Vec<String>,
}

/// Cursor payload shared by hub search and workspace data-only search. Older
/// hub cursors without `workspace_id` remain decodable.
#[derive(Debug, Clone)]
pub struct SearchCursor {
    pub fingerprint: String,
    pub limit: u32,
    pub offset: usize,
    pub library_ids: Vec<String>,
    pub generations: BTreeMap<String, Option<u64>>,
    pub workspace_id: Option<String>,
}

/// Binds a workspace cursor to the workspace id and its full member library
/// set so membership changes invalidate outstanding cursors.
#[derive(Debug, Clone)]
pub struct WorkspaceSearchScope {
    pub workspace_id: String,
    pub member_library_ids: Vec<String>,
}

fn sha256_hex(bytes: impl AsRef<[u8]>) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes.as_ref());
    hex::encode(digest)
}

fn role_value(role: FileRole) -> Value {
    serde_json::to_value(role).unwrap_or(Value::Null)
}

fn content_fingerprint(view: &AssetView) -> String {
    let mut refs: Vec<(String, u32, String, u64)> = view
        .version
        .file_refs
        .iter()
        .map(|file_ref| {
            (
                serde_json::to_string(&role_value(file_ref.role)).unwrap_or_default(),
                file_ref.ordinal,
                file_ref.blob_sha256.clone(),
                file_ref.size_bytes,
            )
        })
        .collect();
    refs.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.cmp(&b.3))
    });
    let material = serde_json::to_value(&refs).unwrap_or(Value::Null);
    sha256_hex(serde_json::to_string(&material).unwrap_or_default())
}

fn is_unavailable(error: &HubError) -> bool {
    matches!(
        error.code.as_str(),
        "library_offline"
            | "library_mismatch"
            | "core_transport_error"
            | "core_protocol_error"
            | "frame_too_large"
    )
}

fn fingerprint_value(
    tenant_id: &str,
    principal: &PrincipalRef,
    params: &HubSearchParams,
    limit: u32,
    library_ids: &[String],
    workspace: Option<&WorkspaceSearchScope>,
) -> String {
    let mut value = json!({
        "v": CURSOR_VERSION,
        "tenant": tenant_id,
        "principal": principal,
        "query": params.query,
        "filters": params.filters,
        "limit": limit,
        "libraries": library_ids,
        "preview": params.preview,
        "result_level": params.effective_result_level(),
    });
    if let Some(scope) = workspace {
        value["workspace"] = json!({
            "id": scope.workspace_id,
            "members": scope.member_library_ids,
        });
    }
    sha256_hex(serde_json::to_string(&value).unwrap_or_default())
}

pub fn encode_search_cursor(payload: &SearchCursor) -> String {
    let mut value = json!({
        "v": CURSOR_VERSION,
        "fp": payload.fingerprint,
        "limit": payload.limit,
        "offset": payload.offset as u64,
        "libraries": payload.library_ids,
        "generations": payload.generations,
    });
    if let Some(workspace_id) = &payload.workspace_id {
        value["workspace_id"] = json!(workspace_id);
    }
    let data = hex::encode(serde_json::to_vec(&value).unwrap_or_default());
    let checksum = sha256_hex(format!("shiori-hub-cursor-v1\n{data}"));
    format!("{data}.{checksum}")
}

pub fn decode_search_cursor(cursor: &str) -> Result<SearchCursor, HubError> {
    let invalid = |reason: &str, message: &str| {
        HubError::new("invalid_request", message)
            .with_detail("field", "cursor")
            .with_detail("reason", reason)
    };
    let Some((data, checksum)) = cursor.split_once('.') else {
        return Err(invalid("invalid_cursor", "cursor is malformed"));
    };
    if !data.is_empty() && checksum.is_empty() {
        return Err(invalid("invalid_cursor", "cursor is malformed"));
    }
    let expected = sha256_hex(format!("shiori-hub-cursor-v1\n{data}"));
    if checksum != expected {
        return Err(invalid("invalid_cursor", "cursor checksum does not match"));
    }
    let bytes = hex::decode(data).map_err(|_| invalid("invalid_cursor", "cursor is malformed"))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| invalid("invalid_cursor", "cursor is malformed"))?;
    if value.get("v").and_then(Value::as_u64) != Some(CURSOR_VERSION) {
        return Err(invalid("invalid_cursor", "cursor version is unsupported"));
    }
    let fingerprint = value
        .get("fp")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("invalid_cursor", "cursor is malformed"))?
        .to_string();
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| invalid("invalid_cursor", "cursor is malformed"))?;
    let offset = value
        .get("offset")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| invalid("invalid_cursor", "cursor is malformed"))?;
    let library_ids: Vec<String> = value
        .get("libraries")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .ok_or_else(|| invalid("invalid_cursor", "cursor is malformed"))?;
    let generations_value = value
        .get("generations")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("invalid_cursor", "cursor is malformed"))?;
    let mut generations = BTreeMap::new();
    for (key, generation) in generations_value {
        let parsed = match generation {
            Value::Null => None,
            other => Some(
                other
                    .as_u64()
                    .ok_or_else(|| invalid("invalid_cursor", "cursor is malformed"))?,
            ),
        };
        generations.insert(key.clone(), parsed);
    }
    let workspace_id = match value.get("workspace_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => return Err(invalid("invalid_cursor", "cursor is malformed")),
    };
    Ok(SearchCursor {
        fingerprint,
        limit,
        offset,
        library_ids,
        generations,
        workspace_id,
    })
}

fn select_libraries(
    state: &HubState,
    tenant_id: &str,
    params: &HubSearchParams,
    cursor: Option<&SearchCursor>,
) -> Result<(Vec<LibraryRecord>, bool), HubError> {
    let tenant_libraries: Vec<LibraryRecord> = state
        .libraries
        .iter()
        .filter(|library| library.tenant_id_or_default() == tenant_id)
        .cloned()
        .collect();
    if tenant_libraries.is_empty() {
        return Err(HubError::new(
            "invalid_request",
            "no libraries are registered with this hub for the current tenant",
        )
        .with_detail("reason", "no_libraries")
        .with_detail("tenant_id", tenant_id.to_string()));
    }
    let explicit = params.libraries.as_ref().filter(|items| !items.is_empty());
    let (records, used_cursor_libs) = match (explicit, cursor) {
        (Some(specs), None) => {
            let mut selected = Vec::new();
            let mut seen = BTreeSet::new();
            for spec in specs {
                let record = resolve_library_for_tenant(state, spec, tenant_id)?;
                if seen.insert(record.library_id.clone()) {
                    selected.push(record.clone());
                }
            }
            (selected, false)
        }
        (Some(specs), Some(payload)) => {
            let mut selected = Vec::new();
            let mut seen = BTreeSet::new();
            for spec in specs {
                let record = resolve_library_for_tenant(state, spec, tenant_id)?;
                if seen.insert(record.library_id.clone()) {
                    selected.push(record.clone());
                }
            }
            let selected_ids: Vec<String> = selected
                .iter()
                .map(|record| record.library_id.clone())
                .collect();
            if selected_ids != payload.library_ids {
                return Err(
                    HubError::new("invalid_request", "cursor library selection differs")
                        .with_detail("field", "cursor")
                        .with_detail("reason", "cursor_mismatch"),
                );
            }
            (selected, true)
        }
        (None, Some(payload)) => {
            let mut selected = Vec::new();
            for id in &payload.library_ids {
                let record = resolve_library_for_tenant(state, id, tenant_id)?;
                selected.push(record.clone());
            }
            (selected, true)
        }
        (None, None) => {
            if params.libraries.is_some() {
                return Err(HubError::new(
                    "invalid_request",
                    "libraries selection must not be empty",
                )
                .with_detail("field", "libraries")
                .with_detail("reason", "empty_selection"));
            }
            (tenant_libraries, false)
        }
    };
    if records.is_empty() {
        return Err(HubError::new("invalid_request", "no libraries selected")
            .with_detail("field", "libraries")
            .with_detail("reason", "no_libraries"));
    }
    Ok((records, used_cursor_libs))
}

fn search_one_library<F>(
    record: &LibraryRecord,
    principal: &PrincipalRef,
    params: &HubSearchParams,
    open_session: &mut F,
) -> Result<LibraryOutcome, HubError>
where
    F: FnMut(&LibraryRecord, &PrincipalRef) -> Result<ApiClient, HubError>,
{
    let mut client = open_session(record, principal)?;
    let mut hits = Vec::new();
    let mut page_cursor: Option<String> = None;
    let mut rank_offset: u32 = 0;
    let mut index_generation: Option<u64> = None;
    let mut capped = false;
    let mut notes = Vec::new();
    let per_library_limit = MAX_SEARCH_LIMIT;
    for _page in 0..MAX_LIBRARY_PAGES {
        let request = SearchParams {
            query: params.query.clone(),
            filters: params.filters.clone(),
            limit: Some(per_library_limit),
            cursor: page_cursor.clone(),
            preview: params.preview.clone(),
            result_level: Some(params.effective_result_level()),
        };
        let result: SearchResult = client.assets_search(&request).map_err(|error| {
            core_client_error(&record.alias, &record.library_id, "assets.search", error)
        })?;
        if let Some(existing) = index_generation {
            if existing != result.index_generation {
                return Err(HubError::new(
                    "conflict",
                    format!(
                        "index generation changed while paging library `{}`",
                        record.alias
                    ),
                )
                .with_detail("reason", "index_generation_changed")
                .with_detail("library_alias", record.alias.clone())
                .with_detail("library_id", record.library_id.clone())
                .with_detail("previous", existing)
                .with_detail("current", result.index_generation));
            }
        } else {
            index_generation = Some(result.index_generation);
        }
        for (index, card) in result.items.iter().enumerate() {
            let rank = rank_offset.saturating_add(index as u32).saturating_add(1);
            let score = record.weight / (RRF_K + rank as f64);
            hits.push(LibraryHit {
                library: LibraryRef::from(record),
                card: card.clone(),
                rank,
                score,
                fingerprint: String::new(),
            });
        }
        rank_offset = rank_offset.saturating_add(result.items.len() as u32);
        if !result.has_more {
            break;
        }
        match result.next_cursor {
            Some(next) => page_cursor = Some(next),
            None => {
                capped = true;
                notes.push(format!("library_result_limit:{}", record.alias));
                break;
            }
        }
        if _page + 1 == MAX_LIBRARY_PAGES {
            capped = true;
            notes.push(format!("library_result_limit:{}", record.alias));
        }
    }
    // Fetch authoritative version file refs to fingerprint content. The hub
    // never opens Blob bytes; it only compares content-addressed refs.
    let mut fingerprints: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut unique: Vec<(String, String)> = Vec::new();
    let mut seen_keys = BTreeSet::new();
    for hit in &hits {
        let key = (hit.card.asset_id.clone(), hit.card.version_id.clone());
        if seen_keys.insert(key.clone()) {
            unique.push(key);
        }
    }
    for chunk in unique.chunks(ASSETS_GET_BATCH) {
        let items: Vec<AssetGetRequest> = chunk
            .iter()
            .map(|(asset_id, version_id)| AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
            })
            .collect();
        let request = AssetsGetParams {
            items,
            include_suggestions: None,
        };
        match client.assets_get(&request) {
            Ok(response) => {
                for item in response.items {
                    if let Some(asset) = item.asset {
                        fingerprints.insert(
                            (asset.asset_id.clone(), asset.selected_version_id.clone()),
                            content_fingerprint(&asset),
                        );
                    }
                }
            }
            Err(_) => {
                notes.push("content_fingerprint_unavailable".to_string());
                break;
            }
        }
    }
    for hit in &mut hits {
        let key = (hit.card.asset_id.clone(), hit.card.version_id.clone());
        if let Some(fingerprint) = fingerprints.get(&key) {
            hit.fingerprint = fingerprint.clone();
        } else {
            hit.fingerprint = format!(
                "fallback:{}:{}:{}",
                record.library_id, hit.card.asset_id, hit.card.version_id
            );
        }
    }
    Ok(LibraryOutcome {
        library: record.clone(),
        online: true,
        index_generation,
        error_code: None,
        error: None,
        hits,
        capped,
        notes,
    })
}

fn failed_library_outcome(record: &LibraryRecord, error: HubError) -> LibraryOutcome {
    LibraryOutcome {
        library: record.clone(),
        online: false,
        index_generation: None,
        error_code: Some(error.code.clone()),
        error: Some(error.message.clone()),
        hits: Vec::new(),
        capped: false,
        notes: Vec::new(),
    }
}

fn validate_hub_search_limit(limit: Option<u32>) -> Result<u32, HubError> {
    match limit {
        None => Ok(DEFAULT_HUB_LIMIT),
        Some(value) if !(1..=MAX_HUB_LIMIT).contains(&value) => Err(HubError::new(
            "invalid_request",
            format!("limit must be between 1 and {MAX_HUB_LIMIT}"),
        )
        .with_detail("field", "limit")
        .with_detail("reason", "out_of_range")),
        Some(value) => Ok(value),
    }
}

fn cursor_mismatch(message: &str) -> HubError {
    HubError::new("invalid_request", message)
        .with_detail("field", "cursor")
        .with_detail("reason", "cursor_mismatch")
}

/// Runs cross-library search over already-selected library records using an
/// injectable per-library data session provider. The hub's own search passes
/// the admin-verified session helper; workspace data-only search passes a
/// local-only session opener.
#[allow(clippy::too_many_arguments)]
pub fn search_libraries<F>(
    tenant_id: &str,
    principal: &PrincipalRef,
    params: &HubSearchParams,
    limit: u32,
    workspace: Option<&WorkspaceSearchScope>,
    selected: &[LibraryRecord],
    decoded_cursor: Option<&SearchCursor>,
    mut open_session: F,
) -> Result<HubSearchResult, HubError>
where
    F: FnMut(&LibraryRecord, &PrincipalRef) -> Result<ApiClient, HubError>,
{
    let library_ids: Vec<String> = selected
        .iter()
        .map(|record| record.library_id.clone())
        .collect();
    let fingerprint =
        fingerprint_value(tenant_id, principal, params, limit, &library_ids, workspace);
    let offset = match decoded_cursor {
        Some(payload) => {
            if payload.fingerprint != fingerprint || payload.limit != limit {
                return Err(cursor_mismatch(
                    "cursor does not match query, filters, limit or libraries",
                ));
            }
            if payload.library_ids != library_ids {
                return Err(cursor_mismatch("cursor library selection differs"));
            }
            if payload.workspace_id.as_deref() != workspace.map(|scope| scope.workspace_id.as_str())
            {
                return Err(cursor_mismatch("cursor workspace scope differs"));
            }
            payload.offset
        }
        None => 0,
    };

    let mut outcomes = Vec::with_capacity(selected.len());
    for record in selected {
        match search_one_library(record, principal, params, &mut open_session) {
            Ok(outcome) => outcomes.push(outcome),
            Err(error) if is_unavailable(&error) => {
                outcomes.push(failed_library_outcome(record, error));
            }
            Err(error) => return Err(error),
        }
    }

    // Cursor safety: every selected library must have the same index
    // generation as when the cursor was issued, and online/offline status
    // must not silently change the merged offset space.
    let mut current_generations: BTreeMap<String, Option<u64>> = BTreeMap::new();
    let mut online = 0u32;
    let mut offline = 0u32;
    let mut coverage_libraries = Vec::with_capacity(outcomes.len());
    for outcome in &outcomes {
        current_generations.insert(outcome.library.library_id.clone(), outcome.index_generation);
        if outcome.online {
            online += 1;
        } else {
            offline += 1;
        }
        coverage_libraries.push(HubLibraryCoverage {
            library_id: outcome.library.library_id.clone(),
            library_alias: outcome.library.alias.clone(),
            library_name: outcome.library.name.clone(),
            online: outcome.online,
            index_generation: outcome.index_generation,
            error_code: outcome.error_code.clone(),
            error: outcome.error.clone(),
        });
    }
    if let Some(payload) = decoded_cursor {
        for (library_id, previous) in &payload.generations {
            let current = current_generations.get(library_id).cloned().flatten();
            match (previous, current) {
                (Some(previous), Some(current)) if *previous == current => {}
                (Some(previous), Some(current)) => {
                    return Err(HubError::new(
                        "conflict",
                        "index generation changed since the cursor was issued",
                    )
                    .with_detail("reason", "index_generation_changed")
                    .with_detail("library_id", library_id.clone())
                    .with_detail("previous", *previous)
                    .with_detail("current", current));
                }
                (Some(previous), None) => {
                    return Err(HubError::new(
                        "conflict",
                        "a library became unavailable since the cursor was issued",
                    )
                    .with_detail("reason", "library_offline")
                    .with_detail("library_id", library_id.clone())
                    .with_detail("previous_index_generation", *previous));
                }
                (None, Some(current)) => {
                    return Err(HubError::new(
                        "conflict",
                        "a previously offline library is now available",
                    )
                    .with_detail("reason", "index_generation_changed")
                    .with_detail("library_id", library_id.clone())
                    .with_detail("previous", Value::Null)
                    .with_detail("current", current));
                }
                (None, None) => {}
            }
        }
    }

    let mut capped = false;
    let mut notes: Vec<String> = Vec::new();
    for outcome in &outcomes {
        capped |= outcome.capped;
        notes.extend(outcome.notes.iter().cloned());
    }

    // Merge by content fingerprint; each source rank contributes an RRF score
    // so raw scores from different model spaces are never compared. Frame-level
    // results also include frame_key so distinct frames of the same version
    // stay separate while identical frames still deduplicate.
    let result_level = params.effective_result_level();
    let mut groups: BTreeMap<String, Vec<LibraryHit>> = BTreeMap::new();
    for outcome in outcomes {
        for hit in outcome.hits {
            let key = if result_level == SearchResultLevel::Frame {
                format!(
                    "{}|{}",
                    hit.fingerprint,
                    hit.card.frame_key.as_deref().unwrap_or("")
                )
            } else {
                hit.fingerprint.clone()
            };
            groups.entry(key).or_default().push(hit);
        }
    }
    let mut merged: Vec<(LibraryHit, Vec<LibraryHit>)> = Vec::with_capacity(groups.len());
    for (_, mut hits) in groups {
        hits.sort_by(compare_hits);
        let representative = hits.remove(0);
        merged.push((representative, hits));
    }
    merged.sort_by(|left, right| compare_representatives(&left.0, &right.0));

    let total = merged.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit as usize).min(total);
    let page = &merged[start..end];
    let items: Vec<HubSearchCard> = page
        .iter()
        .map(|(representative, duplicates)| {
            let shared_version_id = duplicates
                .iter()
                .any(|dup| dup.card.version_id == representative.card.version_id);
            HubSearchCard {
                card: representative.card.clone(),
                library_id: representative.library.library_id.clone(),
                library_alias: representative.library.alias.clone(),
                library_name: representative.library.name.clone(),
                duplicate_sources: duplicates
                    .iter()
                    .map(|dup| HubDuplicateSource {
                        library_id: dup.library.library_id.clone(),
                        library_alias: dup.library.alias.clone(),
                        library_name: dup.library.name.clone(),
                        asset_id: dup.card.asset_id.clone(),
                        version_id: dup.card.version_id.clone(),
                        title: dup.card.title.clone(),
                        rank: dup.rank,
                        score: dup.score,
                    })
                    .collect(),
                rank: representative.rank,
                score: representative.score,
                shared_version_id,
            }
        })
        .collect();

    let requested = selected.len() as u32;
    let partial = offline > 0;
    let coverage = HubCoverage {
        requested,
        online,
        offline,
        partial,
        libraries: coverage_libraries,
    };
    let mut index_generations = BTreeMap::new();
    for (library_id, generation) in &current_generations {
        if let Some(generation) = generation {
            index_generations.insert(library_id.clone(), *generation);
        }
    }
    let mut truncation_reasons = Vec::new();
    if offline > 0 {
        truncation_reasons.push("offline_libraries".to_string());
    }
    if capped {
        truncation_reasons.push("library_result_limit".to_string());
    }
    if online > 1 {
        notes.push("hub_rrf_merge".to_string());
        notes.push("mixed_model_spaces".to_string());
    }
    if offline > 0 && online == 0 {
        notes.push("all_libraries_offline".to_string());
    }
    notes.sort();
    notes.dedup();

    let has_more = end < total;
    let next_cursor = if has_more {
        Some(encode_search_cursor(&SearchCursor {
            fingerprint: fingerprint.clone(),
            limit,
            offset: end,
            library_ids: library_ids.clone(),
            generations: current_generations.clone(),
            workspace_id: workspace.map(|scope| scope.workspace_id.clone()),
        }))
    } else {
        None
    };
    let truncated = partial || capped;
    Ok(HubSearchResult {
        query: params.query.clone(),
        filters: params.filters.clone(),
        items,
        coverage,
        index_generations,
        has_more,
        next_cursor,
        truncated,
        truncation_reasons,
        notes,
    })
}

fn workspace_member_records(
    state: &HubState,
    tenant: &str,
    workspace: &WorkspaceRecord,
) -> Result<Vec<LibraryRecord>, HubError> {
    if workspace.libraries.is_empty() {
        return Err(
            HubError::new("invalid_request", "workspace has no libraries")
                .with_detail("field", "libraries")
                .with_detail("reason", "empty_libraries")
                .with_detail("workspace_id", workspace.id.clone()),
        );
    }
    let mut records = Vec::with_capacity(workspace.libraries.len());
    for member in &workspace.libraries {
        let record = state
            .libraries
            .iter()
            .find(|library| {
                library.tenant_id_or_default() == tenant
                    && library.library_id == member.library_id
            })
            .ok_or_else(|| {
                HubError::new(
                    "library_mismatch",
                    format!(
                        "workspace `{}` references library {} which is no longer registered in tenant `{tenant}`",
                        workspace.id, member.library_id
                    ),
                )
                .with_detail("reason", "workspace_library_missing")
                .with_detail("workspace_id", workspace.id.clone())
                .with_detail("library_alias", member.library_alias.clone())
                .with_detail("library_id", member.library_id.clone())
            })?;
        if record.alias != member.library_alias {
            return Err(HubError::new(
                "library_mismatch",
                format!(
                    "workspace `{}` snapshot alias `{}` does not match registered alias `{}`",
                    workspace.id, member.library_alias, record.alias
                ),
            )
            .with_detail("reason", "workspace_library_alias_changed")
            .with_detail("workspace_id", workspace.id.clone())
            .with_detail("expected_alias", member.library_alias.clone())
            .with_detail("actual_alias", record.alias.clone())
            .with_detail("library_id", member.library_id.clone()));
        }
        records.push(record.clone());
    }
    Ok(records)
}

fn select_workspace_libraries(
    members: &[LibraryRecord],
    workspace_id: &str,
    params: &HubSearchParams,
    cursor: Option<&SearchCursor>,
) -> Result<Vec<LibraryRecord>, HubError> {
    let explicit = params.libraries.as_ref().filter(|items| !items.is_empty());
    match (explicit, cursor) {
        (Some(specs), _) => {
            let mut selected = Vec::new();
            let mut seen = BTreeSet::new();
            for raw in specs {
                let spec = raw.trim();
                let record = members
                    .iter()
                    .find(|record| record.alias == spec || record.library_id == spec)
                    .ok_or_else(|| {
                        HubError::new(
                            "invalid_request",
                            format!("library `{raw}` is not part of workspace `{workspace_id}`"),
                        )
                        .with_detail("field", "libraries")
                        .with_detail("reason", "library_not_in_workspace")
                        .with_detail("workspace_id", workspace_id.to_string())
                        .with_detail("library", raw.clone())
                    })?;
                if seen.insert(record.library_id.clone()) {
                    selected.push(record.clone());
                }
            }
            if let Some(payload) = cursor {
                let selected_ids: Vec<String> = selected
                    .iter()
                    .map(|record| record.library_id.clone())
                    .collect();
                if selected_ids != payload.library_ids {
                    return Err(cursor_mismatch("cursor library selection differs"));
                }
            }
            Ok(selected)
        }
        (None, Some(payload)) => {
            let mut selected = Vec::new();
            for id in &payload.library_ids {
                let record = members
                    .iter()
                    .find(|record| record.library_id == *id)
                    .ok_or_else(|| {
                        cursor_mismatch(
                            "cursor references a library that is no longer in the workspace",
                        )
                    })?;
                selected.push(record.clone());
            }
            Ok(selected)
        }
        (None, None) => {
            if params.libraries.is_some() {
                return Err(HubError::new(
                    "invalid_request",
                    "libraries selection must not be empty",
                )
                .with_detail("field", "libraries")
                .with_detail("reason", "empty_selection"));
            }
            Ok(members.to_vec())
        }
    }
}

impl Hub {
    pub fn search(&self, params: HubSearchParams) -> Result<HubSearchResult, HubError> {
        let state = self.load_state()?;
        let principal = params
            .principal
            .clone()
            .unwrap_or_else(|| state.principal.clone());
        let limit = validate_hub_search_limit(params.limit)?;
        let decoded_cursor = match params.cursor.as_deref() {
            None => None,
            Some(cursor) => Some(decode_search_cursor(cursor)?),
        };
        let tenant_id = self.tenant_id.clone();
        let (selected, _) = select_libraries(&state, &tenant_id, &params, decoded_cursor.as_ref())?;
        search_libraries(
            &tenant_id,
            &principal,
            &params,
            limit,
            None,
            &selected,
            decoded_cursor.as_ref(),
            open_data_session,
        )
    }

    /// Searches the workspace's member libraries using local data-only
    /// sessions (no admin channel, no admin token). Explicit `libraries` are
    /// restricted to workspace members; omitting them selects every member.
    pub fn search_workspace_data_only(
        &self,
        workspace_id: &str,
        principal: &PrincipalRef,
        params: HubSearchParams,
    ) -> Result<HubSearchResult, HubError> {
        self.search_workspace_with_provider(workspace_id, principal, params, |record, principal| {
            crate::session::open_data_only_session(record, principal)
        })
    }

    /// Workspace search with an injectable per-library session provider so
    /// callers can ensure local Cores or substitute a different data opener.
    pub fn search_workspace_with_provider<F>(
        &self,
        workspace_id: &str,
        principal: &PrincipalRef,
        params: HubSearchParams,
        open_session: F,
    ) -> Result<HubSearchResult, HubError>
    where
        F: FnMut(&LibraryRecord, &PrincipalRef) -> Result<ApiClient, HubError>,
    {
        let workspace_id = crate::workspace::validate_workspace_id(workspace_id)?;
        let state = self.load_state()?;
        let tenant_id = self.tenant_id.clone();
        let index = find_workspace_index(&state, &tenant_id, &workspace_id)?;
        let workspace = state.workspaces[index].clone();
        let members = workspace_member_records(&state, &tenant_id, &workspace)?;
        let member_library_ids: Vec<String> = members
            .iter()
            .map(|record| record.library_id.clone())
            .collect();
        let limit = validate_hub_search_limit(params.limit)?;
        let decoded_cursor = match params.cursor.as_deref() {
            None => None,
            Some(cursor) => Some(decode_search_cursor(cursor)?),
        };
        let selected =
            select_workspace_libraries(&members, &workspace.id, &params, decoded_cursor.as_ref())?;
        let scope = WorkspaceSearchScope {
            workspace_id: workspace.id,
            member_library_ids,
        };
        search_libraries(
            &tenant_id,
            principal,
            &params,
            limit,
            Some(&scope),
            &selected,
            decoded_cursor.as_ref(),
            open_session,
        )
    }

    pub fn asset_get(
        &self,
        library_spec: &str,
        params: &AssetsGetParams,
    ) -> Result<HubAssetGetResult, HubError> {
        let (record, mut client) = self.open_route(library_spec)?;
        let result: AssetsGetResult = client.assets_get(params).map_err(|error| {
            core_client_error(&record.alias, &record.library_id, "assets.get", error)
        })?;
        Ok(HubAssetGetResult {
            result,
            library_id: record.library_id,
            library_alias: record.alias,
            library_name: record.name,
        })
    }

    pub fn preview_get(
        &self,
        library_spec: &str,
        params: &PreviewsGetParams,
    ) -> Result<HubPreviewGetResult, HubError> {
        let (record, mut client) = self.open_route(library_spec)?;
        let result: PreviewManifest = client.previews_get(params).map_err(|error| {
            core_client_error(&record.alias, &record.library_id, "previews.get", error)
        })?;
        Ok(HubPreviewGetResult {
            result,
            library_id: record.library_id,
            library_alias: record.alias,
            library_name: record.name,
        })
    }

    pub fn preview_read(
        &self,
        library_spec: &str,
        params: &PreviewReadParams,
    ) -> Result<HubPreviewReadResult, HubError> {
        let (record, mut client) = self.open_route(library_spec)?;
        let result: PreviewReadResult = client.previews_read(params).map_err(|error| {
            core_client_error(&record.alias, &record.library_id, "previews.read", error)
        })?;
        Ok(HubPreviewReadResult {
            result,
            library_id: record.library_id,
            library_alias: record.alias,
            library_name: record.name,
        })
    }

    pub fn content_read(
        &self,
        library_spec: &str,
        params: &ContentReadParams,
    ) -> Result<HubContentReadResult, HubError> {
        let (record, mut client) = self.open_route(library_spec)?;
        let result: ContentReadResult = client.content_read(params).map_err(|error| {
            core_client_error(&record.alias, &record.library_id, "content.read", error)
        })?;
        Ok(HubContentReadResult {
            result,
            library_id: record.library_id,
            library_alias: record.alias,
            library_name: record.name,
        })
    }

    pub fn content_inspect(
        &self,
        library_spec: &str,
        params: &ContentInspectParams,
    ) -> Result<HubContentInspectResult, HubError> {
        let (record, mut client) = self.open_route(library_spec)?;
        let result: ContentInspectResult = client.content_inspect(params).map_err(|error| {
            core_client_error(&record.alias, &record.library_id, "content.inspect", error)
        })?;
        Ok(HubContentInspectResult {
            result,
            library_id: record.library_id,
            library_alias: record.alias,
            library_name: record.name,
        })
    }

    fn open_route(
        &self,
        library_spec: &str,
    ) -> Result<(LibraryRecord, shiori_api::ApiClient), HubError> {
        let state = self.load_state()?;
        let record = resolve_library_for_tenant(&state, library_spec, &self.tenant_id)?.clone();
        let client = open_data_session(&record, &state.principal)?;
        Ok((record, client))
    }
}

fn compare_f64_desc(left: f64, right: f64) -> std::cmp::Ordering {
    right
        .partial_cmp(&left)
        .unwrap_or(std::cmp::Ordering::Equal)
}

fn compare_hits(left: &LibraryHit, right: &LibraryHit) -> std::cmp::Ordering {
    compare_f64_desc(left.score, right.score)
        .then(left.library.library_id.cmp(&right.library.library_id))
        .then(left.card.asset_id.cmp(&right.card.asset_id))
        .then(left.card.version_id.cmp(&right.card.version_id))
        .then(
            left.card
                .frame_key
                .as_deref()
                .unwrap_or("")
                .cmp(right.card.frame_key.as_deref().unwrap_or("")),
        )
}

fn compare_representatives(left: &LibraryHit, right: &LibraryHit) -> std::cmp::Ordering {
    compare_hits(left, right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiori_api::{AssetClass, FrameStructureMode, ProcessingState, ProcessingStatus};

    fn sample_card(asset_id: &str, version_id: &str) -> SearchCard {
        serde_json::from_value(json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "asset_class": "static_image",
            "facts": {
                "source_width": 4,
                "source_height": 4,
                "frame_structure_mode": "single",
                "slot_count": 1,
                "empty_slot_count": 0,
                "has_alpha_channel": true,
                "transparent_pixel_count": 0,
                "is_fully_opaque": true,
            },
            "processing": {
                "previews": "ready",
                "search_index": "ready",
                "derived_paused": false,
            },
        }))
        .expect("sample card")
    }

    fn sample_hit(
        library_id: &str,
        alias: &str,
        asset_id: &str,
        rank: u32,
        weight: f64,
    ) -> LibraryHit {
        LibraryHit {
            library: LibraryRef {
                alias: alias.to_string(),
                library_id: library_id.to_string(),
                name: None,
            },
            card: sample_card(asset_id, "version-1"),
            rank,
            score: weight / (RRF_K + rank as f64),
            fingerprint: format!("fp:{asset_id}"),
        }
    }

    #[test]
    fn cursor_roundtrips_and_rejects_tampering() {
        let mut generations = BTreeMap::new();
        generations.insert("lib-a".to_string(), Some(7));
        generations.insert("lib-b".to_string(), None);
        let payload = SearchCursor {
            fingerprint: "fp".to_string(),
            limit: 10,
            offset: 20,
            library_ids: vec!["lib-a".to_string(), "lib-b".to_string()],
            generations: generations.clone(),
            workspace_id: None,
        };
        let cursor = encode_search_cursor(&payload);
        let decoded = decode_search_cursor(&cursor).expect("decode cursor");
        assert_eq!(decoded.fingerprint, "fp");
        assert_eq!(decoded.limit, 10);
        assert_eq!(decoded.offset, 20);
        assert_eq!(decoded.library_ids, vec!["lib-a", "lib-b"]);
        assert_eq!(decoded.generations["lib-a"], Some(7));
        assert_eq!(decoded.generations["lib-b"], None);
        assert_eq!(decoded.workspace_id, None);
        let tampered = format!("{}0", cursor);
        let error = decode_search_cursor(&tampered).expect_err("tampered cursor");
        assert_eq!(error.code, "invalid_request");
        assert_eq!(error.details["reason"], json!("invalid_cursor"));
        assert!(decode_search_cursor("not-a-cursor").is_err());

        let workspace_payload = SearchCursor {
            fingerprint: "fp2".to_string(),
            limit: 5,
            offset: 0,
            library_ids: vec!["lib-a".to_string()],
            generations,
            workspace_id: Some("ws-1".to_string()),
        };
        let workspace_cursor = encode_search_cursor(&workspace_payload);
        let decoded = decode_search_cursor(&workspace_cursor).expect("decode workspace cursor");
        assert_eq!(decoded.workspace_id.as_deref(), Some("ws-1"));
        assert_eq!(decoded.library_ids, vec!["lib-a"]);
    }

    #[test]
    fn fingerprint_binds_workspace_scope_without_changing_legacy_hub_cursors() {
        let principal = PrincipalRef {
            kind: shiori_api::PrincipalKind::Ai,
            id: "shiori-hub".to_string(),
            display_name: None,
        };
        let params = HubSearchParams {
            query: Some("hero".to_string()),
            ..HubSearchParams::default()
        };
        let ids = vec!["lib-a".to_string()];
        let legacy = fingerprint_value("default", &principal, &params, 10, &ids, None);
        let scope = WorkspaceSearchScope {
            workspace_id: "ws-1".to_string(),
            member_library_ids: ids.clone(),
        };
        let workspace = fingerprint_value("default", &principal, &params, 10, &ids, Some(&scope));
        assert_ne!(legacy, workspace);
        let changed_scope = WorkspaceSearchScope {
            workspace_id: "ws-1".to_string(),
            member_library_ids: vec!["lib-a".to_string(), "lib-b".to_string()],
        };
        let changed = fingerprint_value(
            "default",
            &principal,
            &params,
            10,
            &ids,
            Some(&changed_scope),
        );
        assert_ne!(workspace, changed);
        // Same inputs stay deterministic; workspace scope addition does not
        // alter the legacy digest when workspace is None.
        assert_eq!(
            legacy,
            fingerprint_value("default", &principal, &params, 10, &ids, None)
        );
    }

    #[test]
    fn rrf_ordering_uses_weighted_rank_and_deterministic_ties() {
        // Same rank from libraries with different weights: higher weight wins.
        let heavy = sample_hit("lib-heavy", "heavy", "asset-heavy", 1, 2.0);
        let light = sample_hit("lib-light", "light", "asset-light", 1, 0.5);
        assert_eq!(compare_hits(&heavy, &light), std::cmp::Ordering::Less);
        // Identical scores tie-break on library_id, asset_id, version_id, frame.
        let left = sample_hit("lib-a", "a", "asset-z", 1, 1.0);
        let right = sample_hit("lib-b", "b", "asset-a", 1, 1.0);
        assert_eq!(compare_hits(&left, &right), std::cmp::Ordering::Less);
        // Rank dominates within the same weight.
        let rank1 = sample_hit("lib-a", "a", "asset-1", 1, 1.0);
        let rank2 = sample_hit("lib-a", "a", "asset-2", 2, 1.0);
        assert_eq!(compare_hits(&rank1, &rank2), std::cmp::Ordering::Less);
        assert_eq!(rank1.score, 1.0 / 61.0);
        // Content fingerprint ignores filenames, so renamed identical packages share it.
        let make_view = |name: &str| {
            let mut card = sample_card("asset", "version");
            card.asset_class = AssetClass::StaticImage;
            let view: AssetView = serde_json::from_value(json!({
                "asset_id": "asset",
                "asset_class": "static_image",
                "lifecycle": { "status": "active" },
                "placement": { "path": "/" },
                "current_version_id": "version",
                "selected_version_id": "version",
                "metadata_revision": 1,
                "metadata": { "revision": 1, "fields": {} },
                "version": {
                    "version_id": "version",
                    "asset_id": "asset",
                    "version_number": 1,
                    "origin": "import",
                    "created_at": "2026-12-24T00:00:00Z",
                    "created_by": { "kind": "human" },
                    "file_refs": [{
                        "role": "primary",
                        "ordinal": 0,
                        "name": name,
                        "mime": "image/png",
                        "blob_sha256": "a".repeat(64),
                        "size_bytes": 10,
                    }],
                    "technical_facts": {
                        "mime": "image/png",
                        "size_bytes": 10,
                        "sha256": "a".repeat(64),
                        "source_width": 4,
                        "source_height": 4,
                        "has_alpha_channel": true,
                        "total_pixel_count": 16,
                        "transparent_pixel_count": 0,
                        "is_fully_opaque": true,
                    },
                    "frame_map": { "mode": "none", "frames": [] },
                    "sequences": [],
                    "frame_structure_summary": { "mode": "none", "slot_count": 0, "empty_slot_count": 0 },
                },
                "created_at": "2026-12-24T00:00:00Z",
                "updated_at": "2026-12-24T00:00:00Z",
            }))
            .expect("asset view");
            view
        };
        let a = make_view("alpha.png");
        let b = make_view("renamed.png");
        assert_eq!(content_fingerprint(&a), content_fingerprint(&b));
        let mut different_size = b;
        different_size.version.file_refs[0].size_bytes = 11;
        assert_ne!(
            content_fingerprint(&a),
            content_fingerprint(&different_size)
        );
        // Unused imports guard against API drift in this test module.
        let _ = FrameStructureMode::None;
        let _ = ProcessingStatus {
            previews: ProcessingState::Ready,
            search_index: ProcessingState::Ready,
            derived_paused: false,
        };
    }
}
