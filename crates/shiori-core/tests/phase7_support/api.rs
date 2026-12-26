use super::*;

#[allow(clippy::too_many_arguments)]
pub(crate) fn configure_provider(
    admin: &mut ApiClient,
    provider_id: &str,
    endpoint: &str,
    model: &str,
    version: &str,
    capabilities: Vec<TaskKind>,
    cost_cents_per_call: u64,
    deployment: AnalysisProviderDeployment,
) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: provider_id.to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: endpoint.to_string(),
                model: model.to_string(),
                version: version.to_string(),
                capabilities,
                cost_cents_per_call,
                api_key_env: None,
                enabled: Some(true),
                deployment,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set analysis provider");
}

pub(crate) fn set_policy(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    provider_id: &str,
    outbound_authorized: bool,
) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some(provider_id.to_string()),
                outbound_authorized,
            },
            None,
        )
        .expect("set analysis policy");
}

pub(crate) fn submit_batch(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    asset_ids: Vec<String>,
) -> String {
    admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind,
                asset_ids: Some(asset_ids),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            None,
        )
        .expect("batch submit")
        .job_id
}

pub(crate) fn rights_update(known: bool, value: Option<&str>) -> RightsFieldUpdate {
    RightsFieldUpdate {
        known,
        value: value.map(str::to_string),
    }
}

pub(crate) fn revise_rights(
    admin: &mut ApiClient,
    asset_id: &str,
    expected_revision: u64,
    updates: &[(&str, RightsFieldUpdate)],
) -> RightsView {
    let mut map = BTreeMap::new();
    for (field, update) in updates {
        map.insert((*field).to_string(), update.clone());
    }
    admin
        .admin_rights_revise(
            &AdminRightsReviseParams {
                asset_id: asset_id.to_string(),
                expected_revision,
                updates: map,
                reason: Some("phase7".to_string()),
            },
            None,
        )
        .expect("rights revise")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn access_rule_params(
    principal_kind: PrincipalKind,
    principal_id: &str,
    effect: AccessEffect,
    resource_scope: AccessResourceScope,
    asset_ids: Option<&[String]>,
    field_scope: AccessFieldScope,
    fields: Option<&[&str]>,
    collection_scope: AccessCollectionScope,
    collection_ids: Option<&[String]>,
) -> AccessRuleSetParams {
    AccessRuleSetParams {
        rule_id: None,
        expected_revision: None,
        principal_kind,
        principal_id: principal_id.to_string(),
        effect,
        resource_scope,
        asset_ids: asset_ids.map(|items| items.to_vec()),
        placement_prefix: None,
        field_scope,
        fields: fields.map(|items| items.iter().map(|item| (*item).to_string()).collect()),
        collection_scope,
        collection_ids: collection_ids.map(|items| items.to_vec()),
    }
}

pub(crate) fn allow_assets_with_fields(
    admin: &mut ApiClient,
    principal_id: &str,
    asset_ids: &[String],
    fields: &[&str],
) -> AccessRuleSetResult {
    admin
        .admin_access_rule_set(
            &access_rule_params(
                PrincipalKind::Ai,
                principal_id,
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(asset_ids),
                AccessFieldScope::Names,
                Some(fields),
                AccessCollectionScope::All,
                None,
            ),
            None,
        )
        .expect("set access rule")
}

pub(crate) fn wait_search(
    admin: &mut ApiClient,
    query: &str,
    filters: SearchFilters,
) -> SearchResult {
    wait_until("search results", Duration::from_secs(20), || {
        let result = admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                filters: filters.clone(),
                limit: Some(50),
                cursor: None,
                preview: None,
                result_level: None,
            })
            .ok()?;
        if result.items.is_empty() {
            None
        } else {
            Some(result)
        }
    })
}

pub(crate) fn wait_search_ids(
    admin: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    expected: &[&str],
) -> SearchResult {
    wait_until(
        "search contains expected assets",
        Duration::from_secs(20),
        || {
            let result = match admin.assets_search(&SearchParams {
                query: query.map(str::to_string),
                filters: filters.clone(),
                limit: Some(50),
                cursor: None,
                preview: None,
                result_level: None,
            }) {
                Ok(result) => result,
                Err(error) => {
                    panic!("search failed while waiting: {error:?}");
                }
            };
            let ids: Vec<&str> = result
                .items
                .iter()
                .map(|card| card.asset_id.as_str())
                .collect();
            if expected.iter().all(|id| ids.contains(id)) {
                Some(result)
            } else {
                None
            }
        },
    )
}

pub(crate) fn wait_media_index(
    admin: &mut ApiClient,
    asset_id: &str,
    version_id: &str,
    timeout: Duration,
) -> JobView {
    wait_until("media index job", timeout, || {
        let inspect = admin
            .content_inspect(&ContentInspectParams {
                asset_id: asset_id.to_string(),
                version_id: Some(version_id.to_string()),
                include_units: None,
                units_limit: None,
                units_cursor: None,
            })
            .ok()?;
        if let Some(index) = &inspect.timed_index
            && index.version_id == version_id
            && matches!(index.status.as_str(), "done" | "partial" | "failed")
            && let Some(job_id) = &index.job_id
        {
            let job = admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.clone(),
                })
                .ok()?;
            if job.status.is_terminal() {
                return Some(job);
            }
        }
        None
    })
}

pub(crate) fn content_units_for(
    admin: &mut ApiClient,
    asset_id: &str,
    kind: Option<&str>,
) -> Vec<ContentUnitView> {
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let page = admin
            .content_units(&ContentUnitsParams {
                asset_id: asset_id.to_string(),
                version_id: None,
                kind: kind.map(str::to_string),
                limit: Some(200),
                cursor,
            })
            .expect("content units");
        items.extend(page.items);
        if !page.has_more {
            return items;
        }
        cursor = page.next_cursor;
    }
}

pub(crate) fn approval_free_metadata_patch(summary: &str) -> MetadataPatch {
    MetadataPatch {
        summary: Some(summary.to_string()),
        ..MetadataPatch::default()
    }
}

pub(crate) fn read_events(
    client: &mut ApiClient,
    after_seq: u64,
) -> (Vec<Event>, u64, u64, u64, bool) {
    let mut all = Vec::new();
    let mut cursor = after_seq;
    loop {
        let page = client
            .events_read(&EventsReadParams {
                after_seq: Some(cursor),
                limit: Some(500),
            })
            .expect("events.read");
        let latest = page.latest_seq;
        let epoch = page.stream_epoch;
        let gap = page.gap;
        let next = page.next_seq;
        let has_more = page.has_more;
        all.extend(page.events);
        cursor = next;
        if !has_more {
            return (all, cursor, latest, epoch, gap);
        }
    }
}

pub(crate) fn latest_event_seq(client: &mut ApiClient) -> u64 {
    client
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("events bounds")
        .latest_seq
}

pub(crate) fn authority_fingerprint(conn: &Connection, asset_ids: &[String]) -> Value {
    let mut assets = Vec::new();
    let mut versions = Vec::new();
    let mut file_refs = Vec::new();
    for asset_id in asset_ids {
        let row: Value = conn
            .query_row(
                "SELECT asset_id, lifecycle, current_version_id, metadata_revision,
                        title, summary, description, category, series,
                        applicable_scenes_json, avoid_scenes_json, notes, tags_json
                 FROM assets WHERE asset_id = ?1",
                rusqlite::params![asset_id],
                |row| {
                    Ok(json!({
                        "asset_id": row.get::<_, String>(0)?,
                        "lifecycle": row.get::<_, String>(1)?,
                        "current_version_id": row.get::<_, Option<String>>(2)?,
                        "metadata_revision": row.get::<_, i64>(3)?,
                        "title": row.get::<_, Option<String>>(4)?,
                        "summary": row.get::<_, Option<String>>(5)?,
                        "description": row.get::<_, Option<String>>(6)?,
                        "category": row.get::<_, Option<String>>(7)?,
                        "series": row.get::<_, Option<String>>(8)?,
                        "applicable_scenes_json": row.get::<_, String>(9)?,
                        "avoid_scenes_json": row.get::<_, String>(10)?,
                        "notes": row.get::<_, Option<String>>(11)?,
                        "tags_json": row.get::<_, String>(12)?,
                    }))
                },
            )
            .expect("asset fingerprint");
        assets.push(row);
        let version_rows: Vec<Value> = {
            let mut statement = conn
                .prepare(
                    "SELECT version_id, version_number, origin, technical_facts_json,
                            frame_map_json, sequences_json, default_sequence,
                            frame_structure_summary_json
                     FROM asset_versions WHERE asset_id = ?1 ORDER BY version_number",
                )
                .expect("prepare versions");
            statement
                .query_map(rusqlite::params![asset_id], |row| {
                    Ok(json!({
                        "version_id": row.get::<_, String>(0)?,
                        "version_number": row.get::<_, i64>(1)?,
                        "origin": row.get::<_, String>(2)?,
                        "technical_facts_json": row.get::<_, String>(3)?,
                        "frame_map_json": row.get::<_, String>(4)?,
                        "sequences_json": row.get::<_, String>(5)?,
                        "default_sequence": row.get::<_, Option<String>>(6)?,
                        "frame_structure_summary_json": row.get::<_, String>(7)?,
                    }))
                })
                .expect("version query")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("versions")
        };
        versions.extend(version_rows);
        let refs: Vec<Value> = {
            let mut statement = conn
                .prepare(
                    "SELECT r.version_id, r.role, r.ordinal, r.position, r.name, r.mime,
                            r.blob_sha256, r.size_bytes
                     FROM version_file_refs r
                     JOIN asset_versions v ON v.version_id = r.version_id
                     WHERE v.asset_id = ?1 ORDER BY r.version_id, r.role, r.ordinal",
                )
                .expect("prepare refs");
            statement
                .query_map(rusqlite::params![asset_id], |row| {
                    Ok(json!({
                        "version_id": row.get::<_, String>(0)?,
                        "role": row.get::<_, String>(1)?,
                        "ordinal": row.get::<_, i64>(2)?,
                        "position": row.get::<_, i64>(3)?,
                        "name": row.get::<_, String>(4)?,
                        "mime": row.get::<_, String>(5)?,
                        "blob_sha256": row.get::<_, String>(6)?,
                        "size_bytes": row.get::<_, i64>(7)?,
                    }))
                })
                .expect("refs query")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("refs")
        };
        file_refs.extend(refs);
    }
    json!({
        "assets": assets,
        "versions": versions,
        "file_refs": file_refs,
    })
}
