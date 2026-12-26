use super::corpus::*;
use super::eval_support::*;
use super::support::*;
use super::*;

pub(crate) struct FreshnessProbe {
    pub(crate) red: ImportedAsset,
    pub(crate) series: ImportedAsset,
    pub(crate) active_versions: HashMap<String, String>,
    pub(crate) root_id: String,
    pub(crate) facet_fields: Option<Vec<String>>,
    pub(crate) old_series_preview_id: String,
    pub(crate) old_series_preview_sha: String,
    pub(crate) stale_cursor: String,
    pub(crate) generation_before_pause: u64,
    pub(crate) freshness_leakage: usize,
}

pub(crate) fn freshness_begin(
    admin: &mut ApiClient,
    data: &mut ApiClient,
    assets: &HashMap<String, ImportedAsset>,
    current_versions: &HashMap<String, String>,
) -> FreshnessProbe {
    // Freshness / leakage probe with index consumption paused while analysis
    // and query embedding reads remain available.
    let red = assets["named_red"].clone();
    let series = assets["named_series"].clone();
    let active_versions = current_versions.to_owned();
    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let facet_fields = Some(vec![
        "asset_class".to_string(),
        "frame_structure_mode".to_string(),
        "playback_frame_count".to_string(),
    ]);
    let baseline_facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: facet_fields.clone(),
        })
        .expect("baseline facets");
    assert_eq!(
        facet_count(&baseline_facets, "asset_class", "frame_sequence"),
        11
    );
    assert_eq!(
        facet_count(&baseline_facets, "asset_class", "static_image"),
        1
    );
    assert_eq!(
        facet_count(&baseline_facets, "frame_structure_mode", "grid"),
        11
    );
    assert_eq!(
        facet_count(&baseline_facets, "frame_structure_mode", "single"),
        1
    );
    assert_eq!(
        facet_count(&baseline_facets, "playback_frame_count", "7"),
        7
    );
    assert_eq!(
        facet_count(&baseline_facets, "playback_frame_count", "8"),
        1
    );
    assert_eq!(
        facet_count(&baseline_facets, "playback_frame_count", "4"),
        3
    );

    // Warm preview caches before pausing derivative consumption.
    let old_series_preview = data
        .previews_get(&PreviewsGetParams {
            asset_id: series.asset_id.clone(),
            version_id: Some(series.version_id.clone()),
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old series preview manifest");
    let old_series_preview_id = old_series_preview.preview_id.clone();
    let old_series_read = data
        .previews_read(&PreviewReadParams {
            preview_id: old_series_preview_id.clone(),
            max_size: None,
        })
        .expect("warm old series preview");
    assert_eq!(old_series_read.preview.version_id, series.version_id);
    let old_series_preview_sha = old_series_read.image_sha256.clone();
    let old_red_preview = data
        .previews_get(&PreviewsGetParams {
            asset_id: red.asset_id.clone(),
            version_id: Some(red.version_id.clone()),
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old red preview manifest");
    let old_red_read = data
        .previews_read(&PreviewReadParams {
            preview_id: old_red_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("warm old red preview");
    assert_eq!(old_red_read.preview.version_id, red.version_id);

    // Capture a cursor into the full active set before pausing index updates.
    let cursor_before = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(11),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("cursor baseline search");
    assert_eq!(cursor_before.items.len(), 11);
    assert!(cursor_before.has_more);
    let stale_cursor = cursor_before.next_cursor.clone().expect("stale cursor");

    let generation_before_pause = admin.server_info().expect("server info").index_generation;
    let paused = admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    assert!(paused.index_paused);
    assert!(
        !admin
            .admin_server_info()
            .expect("admin server info")
            .server
            .derived_paused,
        "pause_index must not report full derived pause"
    );

    let freshness_leakage = 0usize;

    FreshnessProbe {
        red,
        series,
        active_versions,
        root_id,
        facet_fields,
        old_series_preview_id,
        old_series_preview_sha,
        stale_cursor,
        generation_before_pause,
        freshness_leakage,
    }
}

pub(crate) fn freshness_replace_paused(
    admin: &mut ApiClient,
    data: &mut ApiClient,
    probe: &mut FreshnessProbe,
) -> (String, String) {
    let series = &probe.series;
    let active_versions = &mut probe.active_versions;
    let root_id = probe.root_id.clone();
    let facet_fields = probe.facet_fields.clone();
    let old_series_preview_id = probe.old_series_preview_id.clone();
    let old_series_preview_sha = probe.old_series_preview_sha.clone();
    let stale_cursor = probe.stale_cursor.clone();
    let mut leakage = probe.freshness_leakage;
    // 1) Replace asset content while index consumption is paused.
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: series.asset_id.clone(),
                expected_version: series.version_id.clone(),
                root_id: Some(root_id),
                source: "named/starlight.png".to_string(),
                files: None,
                frame_structure: Some(sequence_structure(4, 12.0, false, false)),
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace series");
    let new_version_id = replaced.current_version_id.clone();
    assert_ne!(new_version_id, series.version_id);
    active_versions.insert(series.asset_id.clone(), new_version_id.clone());
    let after_replace = data
        .assets_search(&SearchParams {
            query: Some("星火系列".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(true),
                columns: None,
                max_size: None,
            }),
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("replace freshness search");
    let series_card = after_replace
        .items
        .iter()
        .find(|card| card.asset_id == series.asset_id)
        .unwrap_or_else(|| {
            panic!(
                "replaced series missing from results: {:?}",
                after_replace.items
            )
        });
    assert_eq!(series_card.version_id, new_version_id);
    assert_ne!(series_card.version_id, series.version_id);
    for card in &after_replace.items {
        if card.asset_id == series.asset_id && card.version_id != new_version_id {
            leakage += 1;
        }
        if card.version_id == series.version_id {
            leakage += 1;
        }
    }
    assert!(
        series_card.processing.derived_paused,
        "search card must reflect paused index consumption"
    );
    assert_eq!(
        series_card.processing.search_index,
        ProcessingState::Pending
    );
    assert_eq!(series_card.processing.previews, ProcessingState::Pending);
    assert!(
        series_card.inline_preview.is_none(),
        "inline preview must not be generated while index/preview derivation is paused"
    );
    assert!(after_replace.truncated);
    assert!(
        after_replace
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );
    let new_ref = series_card.preview_ref.clone().expect("new preview ref");
    assert_eq!(new_ref.asset_id, series.asset_id);
    assert_eq!(new_ref.version_id, new_version_id);
    assert_eq!(new_ref.kind, PreviewKind::ContactSheet);
    assert_ne!(new_ref.preview_id, old_series_preview_id);

    // Old preview remains explicitly readable as history with the old version,
    // while the new preview reference resolves only to the new version.
    let old_series_after = data
        .previews_read(&PreviewReadParams {
            preview_id: old_series_preview_id.clone(),
            max_size: None,
        })
        .expect("old preview explicit read after replace");
    assert_eq!(old_series_after.preview.version_id, series.version_id);
    assert_eq!(old_series_after.image_sha256, old_series_preview_sha);
    let new_manifest = data
        .previews_get(&PreviewsGetParams {
            asset_id: series.asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("new preview manifest after replace");
    assert_eq!(new_manifest.preview_id, new_ref.preview_id);
    assert_eq!(new_manifest.version_id, new_version_id);
    for (index, frame) in new_manifest.frames.iter().enumerate() {
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.label, index as u32 + 1);
        assert!(!frame.frame_key.is_empty());
    }
    let new_read_error = expect_api_error(data.previews_read(&PreviewReadParams {
        preview_id: new_ref.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(new_read_error.code, ErrorCode::Conflict);
    assert_eq!(new_read_error.details["reason"], "derived_paused");
    let current_content = data
        .content_read(&ContentReadParams {
            asset_id: series.asset_id.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("current content read after replace");
    assert_eq!(current_content.version_id, new_version_id);
    let historical_content = data
        .content_read(&ContentReadParams {
            asset_id: series.asset_id.clone(),
            version_id: Some(series.version_id.clone()),
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("historical content read after replace");
    assert_eq!(historical_content.version_id, series.version_id);

    let facets_after_replace = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: facet_fields.clone(),
        })
        .expect("facets after replace");
    assert_eq!(
        facet_count(&facets_after_replace, "asset_class", "frame_sequence"),
        11
    );
    assert_eq!(
        facet_count(&facets_after_replace, "asset_class", "static_image"),
        1
    );
    assert_eq!(
        facet_count(&facets_after_replace, "frame_structure_mode", "grid"),
        11
    );
    assert_eq!(
        facet_count(&facets_after_replace, "frame_structure_mode", "single"),
        1
    );
    assert_eq!(
        facets_after_replace.index_generation,
        after_replace.index_generation
    );

    // Old cursor still decodes against the unchanged active count, but only
    // returns current versions.
    let cursor_page_after_replace = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(11),
            cursor: Some(stale_cursor.clone()),
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("cursor across replace");
    assert_eq!(cursor_page_after_replace.items.len(), 1);
    for card in &after_replace.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "replace search returned stale version for {}",
            card.asset_id
        );
    }
    for card in &cursor_page_after_replace.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "cursor page returned stale version for {}",
            card.asset_id
        );
    }

    probe.freshness_leakage = leakage;
    (new_version_id, new_ref.preview_id.clone())
}

pub(crate) fn freshness_trash_and_index_lag(
    admin: &mut ApiClient,
    data: &mut ApiClient,
    probe: &mut FreshnessProbe,
    library: &Path,
) {
    let red = &probe.red;
    let series = &probe.series;
    let active_versions = &mut probe.active_versions;
    let stale_cursor = probe.stale_cursor.clone();
    let facet_fields = probe.facet_fields.clone();
    let mut leakage = probe.freshness_leakage;
    // 2) Move an asset to trash while index consumption is paused.
    let trashed = admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: red.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash red");
    assert_eq!(trashed.status, BatchStatus::Succeeded);
    active_versions.remove(&red.asset_id);
    let after_trash = search_with(
        data,
        Some("赤红下坠"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("trash leakage probe");
    if after_trash
        .items
        .iter()
        .any(|card| card.asset_id == red.asset_id)
    {
        leakage += 1;
    }
    assert!(
        after_trash
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id),
        "trashed asset leaked in query results: {:?}",
        after_trash.items
    );
    for card in &after_trash.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "trash probe returned stale version for {}",
            card.asset_id
        );
    }
    let all_after_trash = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("all assets after trash");
    assert_eq!(all_after_trash.items.len(), 11);
    assert!(
        all_after_trash
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    for card in &all_after_trash.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "structured search returned stale version for {}",
            card.asset_id
        );
    }
    let facets_after_trash = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: facet_fields,
        })
        .expect("facets after trash");
    assert_eq!(
        facet_count(&facets_after_trash, "asset_class", "frame_sequence"),
        10
    );
    assert_eq!(
        facet_count(&facets_after_trash, "asset_class", "static_image"),
        1
    );
    assert_eq!(
        facet_count(&facets_after_trash, "frame_structure_mode", "grid"),
        10
    );
    assert_eq!(
        facet_count(&facets_after_trash, "frame_structure_mode", "single"),
        1
    );
    assert_eq!(
        facet_count(&facets_after_trash, "playback_frame_count", "7"),
        7
    );
    assert_eq!(
        facet_count(&facets_after_trash, "playback_frame_count", "4"),
        2
    );
    assert_eq!(
        facet_count(&facets_after_trash, "playback_frame_count", "8"),
        1
    );

    // Shrinking the active set invalidates the old offset cursor.
    let stale_after_trash = expect_api_error(data.assets_search(&SearchParams {
        query: None,
        filters: SearchFilters::default(),
        limit: Some(11),
        cursor: Some(stale_cursor.clone()),
        preview: None,
        result_level: Some(SearchResultLevel::Asset),
    }));
    assert_eq!(stale_after_trash.code, ErrorCode::InvalidRequest);
    assert_eq!(stale_after_trash.details["reason"], "invalid_cursor");

    // The authoritative store has moved on while the derived search index is
    // still frozen at the previous version/list; the outbox remains backlogged.
    {
        let db = db_conn(library);
        let indexed_version: String = db
            .query_row(
                "SELECT version_id FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![series.asset_id],
                |row| row.get(0),
            )
            .expect("indexed series version");
        assert_eq!(
            indexed_version, series.version_id,
            "search_documents must lag while index consumption is paused"
        );
        let pending_outbox: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .expect("pending outbox");
        assert!(pending_outbox > 0, "outbox should retain a backlog");
    }

    probe.freshness_leakage = leakage;
}

pub(crate) fn freshness_permission_and_revoke(
    admin: &mut ApiClient,
    data: &mut ApiClient,
    session_id: &str,
    red: &ImportedAsset,
    series: &ImportedAsset,
    new_version_id: &str,
    old_series_preview_id: &str,
) {
    let session_id = session_id.to_string();
    let red = red.clone();
    let series = series.clone();
    let new_version_id = new_version_id.to_string();
    let old_series_preview_id = old_series_preview_id.to_string();
    // 3) Permission/session changes and revocation take effect immediately.
    admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session_id.to_string(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set session tier");
    assert_eq!(
        data.session_info().expect("session info").effective_tier,
        Some(CapabilityTier::MetadataWrite)
    );
    let tier_search = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("read after tier change");
    assert_eq!(tier_search.items.len(), 11);
    assert!(
        tier_search
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session_id.to_string(),
                tier: CapabilityTier::ReadOnly,
            },
            None,
        )
        .expect("restore session tier");
    assert_eq!(
        data.session_info().expect("session info").effective_tier,
        Some(CapabilityTier::ReadOnly)
    );
    admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session_id.to_string(),
            },
            None,
        )
        .expect("revoke eval session");
    let revoked_error = expect_api_error(data.assets_search(&SearchParams::default()));
    assert_eq!(revoked_error.code, ErrorCode::Unauthenticated);
    assert_eq!(
        revoked_error.details["reason"],
        Value::String("session_revoked".to_string())
    );
    let revoked_facets = expect_api_error(data.facets_list(&FacetsListParams::default()));
    assert_eq!(revoked_facets.code, ErrorCode::Unauthenticated);
    let revoked_preview_get = expect_api_error(data.previews_get(&PreviewsGetParams {
        asset_id: series.asset_id.clone(),
        version_id: Some(new_version_id.clone()),
        kind: PreviewKind::ContactSheet,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(revoked_preview_get.code, ErrorCode::Unauthenticated);
    let revoked_preview_read = expect_api_error(data.previews_read(&PreviewReadParams {
        preview_id: old_series_preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(revoked_preview_read.code, ErrorCode::Unauthenticated);
    let revoked_content = expect_api_error(data.content_read(&ContentReadParams {
        asset_id: series.asset_id.clone(),
        version_id: None,
        file_role: None,
        ordinal: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(revoked_content.code, ErrorCode::Unauthenticated);
}

pub(crate) fn freshness_resume_checks(
    admin: &mut ApiClient,
    probe: &mut FreshnessProbe,
    library: &Path,
    new_version_id: &str,
    new_preview_id: &str,
    generation_before_pause: u64,
) -> u64 {
    let red = &probe.red;
    let series = &probe.series;
    let active_versions = &mut probe.active_versions;
    let new_version_id = new_version_id.to_string();
    let new_preview_id = new_preview_id.to_string();
    let mut leakage = probe.freshness_leakage;
    // 4) Resume index consumption: backlog replays, new previews become
    // readable, and no deleted/old version reappears.
    let resumed = admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
    assert!(!resumed.index_paused);
    wait_until("index replay after resume", || {
        let db = db_conn(library);
        let indexed_version: Option<String> = db
            .query_row(
                "SELECT version_id FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![series.asset_id],
                |row| row.get(0),
            )
            .ok();
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap_or(1);
        (indexed_version.as_deref() == Some(new_version_id.as_str()) && pending == 0).then_some(())
    });
    let generation_after_resume = admin.server_info().expect("server info").index_generation;
    assert!(
        generation_after_resume > generation_before_pause,
        "index generation must advance across mutations and replay"
    );
    let after_resume = admin
        .assets_search(&SearchParams {
            query: Some("星火系列".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(true),
                columns: None,
                max_size: None,
            }),
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("resumed series search");
    let resumed_card = after_resume
        .items
        .iter()
        .find(|card| card.asset_id == series.asset_id)
        .unwrap_or_else(|| panic!("resumed series missing: {:?}", after_resume.items));
    assert_eq!(resumed_card.version_id, new_version_id);
    assert_ne!(resumed_card.version_id, series.version_id);
    assert!(
        after_resume
            .items
            .iter()
            .all(|card| card.version_id != series.version_id)
    );
    assert!(!resumed_card.processing.derived_paused);
    assert_eq!(resumed_card.processing.search_index, ProcessingState::Ready);
    let inline = resumed_card
        .inline_preview
        .as_ref()
        .expect("inline preview after resume");
    assert_eq!(inline.preview.preview_id, new_preview_id);
    assert_eq!(inline.preview.version_id, new_version_id);
    assert_eq!(inline.preview.kind, PreviewKind::ContactSheet);
    for (index, frame) in inline.preview.frames.iter().enumerate() {
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.label, index as u32 + 1);
        assert!(!frame.frame_key.is_empty());
    }
    let new_read_after_resume = admin
        .previews_read(&PreviewReadParams {
            preview_id: new_preview_id.clone(),
            max_size: None,
        })
        .expect("new preview read after resume");
    assert_eq!(new_read_after_resume.preview, inline.preview);
    let after_resume_all = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("all assets after resume");
    assert_eq!(after_resume_all.items.len(), 11);
    assert!(
        after_resume_all
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    for card in &after_resume_all.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "structured search after resume returned stale version for {}",
            card.asset_id
        );
    }
    let after_resume_red = search_with(
        admin,
        Some("赤红下坠"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("trash probe after resume");
    if after_resume_red
        .items
        .iter()
        .any(|card| card.asset_id == red.asset_id)
    {
        leakage += 1;
    }
    assert!(
        after_resume_red
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    for card in &after_resume_red.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "post-resume query returned stale version for {}",
            card.asset_id
        );
    }
    let facets_after_resume = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("facets after resume");
    assert_eq!(
        facet_count(&facets_after_resume, "asset_class", "frame_sequence"),
        10
    );
    assert_eq!(
        facet_count(&facets_after_resume, "asset_class", "static_image"),
        1
    );

    probe.freshness_leakage = leakage;
    generation_after_resume
}
