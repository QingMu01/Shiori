use super::*;

pub(crate) fn step2_model_transfer(st: &mut JointState) {
    let source = &mut st.source;
    let target = &mut st.target;
    let hub_a = &st.hub_a;
    let spine_asset = st.spine_asset.clone();
    let spine_version = st.spine_version.clone();
    let gltf_asset = st.gltf_asset.clone();
    let spine_blob = st.spine_blob.clone();
    let mut ai = st.ai.take().expect("ai session");

    // Model selection, inspection and previews through the AI session.
    let model_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                asset_class: Some(AssetClass::Model),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("model search");
    let model_ids: HashSet<String> = model_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert_eq!(
        model_ids,
        HashSet::from([spine_asset.clone(), gltf_asset.clone()])
    );
    let spine_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                model_family: Some("spine".to_string()),
                model_action: Some("walk".to_string()),
                model_skin: Some("alt".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("spine search");
    assert_eq!(spine_search.items.len(), 1);
    assert_eq!(spine_search.items[0].asset_id, spine_asset);
    let gltf_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                model_family: Some("3d".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("gltf search");
    assert_eq!(gltf_search.items.len(), 1);
    assert_eq!(gltf_search.items[0].asset_id, gltf_asset);
    let model_facets = ai
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["model_family".to_string(), "model_action".to_string()]),
        })
        .expect("model facets");
    let family_facet = model_facets
        .fields
        .iter()
        .find(|field| field.name == "model_family")
        .expect("model family facet");
    assert_eq!(
        family_facet
            .values
            .iter()
            .find(|value| value.value == "spine")
            .map(|value| value.count),
        Some(1)
    );
    assert_eq!(
        family_facet
            .values
            .iter()
            .find(|value| value.value == "3d")
            .map(|value| value.count),
        Some(1)
    );
    let spine_inspect = ai
        .content_inspect(&ContentInspectParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("spine inspect");
    assert_eq!(spine_inspect.capability.format_id, "spine_skeleton");
    assert_eq!(spine_inspect.profile.parse_state, ContentParseState::Parsed);
    let spine_model = spine_inspect.model.expect("spine model summary");
    assert_eq!(spine_model.family, "spine");
    assert!(spine_model.actions.contains(&"walk".to_string()));
    assert!(spine_model.skins.contains(&"alt".to_string()));
    let spine_preview = ai
        .previews_model(&PreviewsModelParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                skin: Some("alt".to_string()),
                animation: Some("walk".to_string()),
                sample_ms: Some(250),
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("spine preview");
    assert!(!spine_preview.preview.frames.is_empty());
    assert_eq!(spine_preview.preview.processor.id, "shiori-spine-collage");
    let spine_meta = spine_preview.preview.model.expect("spine preview meta");
    assert_eq!(spine_meta.skin.as_deref(), Some("alt"));
    assert_eq!(spine_meta.animation.as_deref(), Some("walk"));
    let gltf_preview = ai
        .previews_model(&PreviewsModelParams {
            asset_id: gltf_asset.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("gltf preview");
    assert!(!gltf_preview.preview.frames.is_empty());
    assert_eq!(gltf_preview.preview.model.expect("gltf meta").family, "3d");

    // Hub transfer with an interrupted export and resumed completion.
    let plan = hub_a
        .transfer_plan(TransferPlanParams {
            source: "source".to_string(),
            target: "target".to_string(),
            asset_id: spine_asset.clone(),
            placement_override: None,
        })
        .expect("transfer plan");
    assert!(plan.ready, "{plan:?}");
    assert_eq!(plan.source_version_id, spine_version);
    assert_eq!(plan.placement.path, "/models/spine");
    assert_eq!(plan.steps, vec!["export", "import", "finalize"]);
    let target_before = target
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: spine_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("target before transfer");
    assert!(target_before.items[0].asset.is_none());
    let exported = hub_a
        .transfer_commit(TransferCommitParams {
            transfer_id: Some(plan.transfer_id.clone()),
            stop_after: Some("export".to_string()),
            ..TransferCommitParams::default()
        })
        .expect("transfer export phase");
    assert_eq!(exported.record.state, "exported");
    assert!(exported.record.exported_at.is_some());
    assert!(exported.record.package_digest.is_some());
    let package_dir = PathBuf::from(&plan.package_dir);
    assert!(package_dir.join("transfer.json").is_file());
    assert!(package_dir.join("blobs").is_dir());
    let source_status_mid = source
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: plan.transfer_id.clone(),
        })
        .expect("source status mid");
    assert_eq!(source_status_mid.export.unwrap().state, "exported");
    assert!(
        source
            .admin
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: plan.transfer_id.clone(),
            })
            .unwrap()
            .import
            .is_none()
    );
    assert_eq!(
        source.get_asset(&spine_asset).lifecycle.status,
        LifecycleState::Active
    );
    assert!(
        target
            .admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: spine_asset.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .is_none()
    );
    let resumed = hub_a
        .transfer_resume_one(&plan.transfer_id)
        .expect("resume transfer");
    assert_eq!(resumed.record.state, "completed");
    assert_eq!(resumed.verified, Some(true), "{resumed:?}");
    assert_eq!(
        source.get_asset(&spine_asset).lifecycle.status,
        LifecycleState::Trashed
    );
    let moved_spine = target.get_asset(&spine_asset);
    assert_eq!(moved_spine.lifecycle.status, LifecycleState::Active);
    assert_eq!(moved_spine.current_version_id, spine_version);
    assert_eq!(moved_spine.placement.path, "/models/spine");
    assert_eq!(moved_spine.version.file_refs[0].blob_sha256, spine_blob);
    let moved_inspect = target
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("moved spine inspect");
    assert_eq!(moved_inspect.capability.format_id, "spine_skeleton");
    let moved_preview = target
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                skin: Some("default".to_string()),
                animation: Some("walk".to_string()),
                sample_ms: Some(100),
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("moved spine preview");
    assert!(!moved_preview.preview.frames.is_empty());
    let moved_search = hub_a
        .search(HubSearchParams {
            query: Some("英雄动作集".to_string()),
            limit: Some(10),
            ..HubSearchParams::default()
        })
        .expect("hub search after move");
    let moved_card = moved_search
        .items
        .iter()
        .find(|item| item.card.asset_id == spine_asset)
        .expect("moved spine card");
    assert_eq!(moved_card.library_alias, "target");
    assert!(
        moved_search
            .items
            .iter()
            .all(|item| item.library_alias != "source")
    );

    st.ai = Some(ai);
}
