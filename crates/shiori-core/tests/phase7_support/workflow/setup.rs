use super::*;

pub(crate) fn joint_setup(upgraded: bool) -> JointState {
    let has_ffmpeg = require_ffmpeg_or_skip("phase7 joint workflow timed audio");

    let (mut source, historical_seed) = if upgraded {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut ws, seed) = Workspace::start_historical(tmp, HISTORICAL_V1_SCHEMA_VERSION);
        let info = ws.admin.admin_server_info().expect("historical core info");
        assert_eq!(info.server.library_schema_version, 23);
        assert_eq!(info.server.library_id, seed.library_id);
        assert_eq!(
            migration_backups(&ws.library, "migration-v14-to-v23-").len(),
            1
        );
        (ws, Some(seed))
    } else {
        (Workspace::start(), None)
    };
    let source_library_id = source
        .admin
        .admin_server_info()
        .expect("source info")
        .server
        .library_id;

    // Shared source fixture: two effect frames, a hidden distractor, a timed
    // audio clip with subtitles, a Spine atlas/action package, a glTF model and
    // a scratch asset for lifecycle events.
    if historical_seed.is_none() {
        source.write(
            "a/upward_burst.png",
            &samples::source_png(SampleCode::A).expect("sample A"),
        );
        source.write(
            "d/upward_burst.png",
            &samples::source_png(SampleCode::D).expect("sample D"),
        );
    }
    source.write("effects/peer.png", &seeded_png(128, 64, 7));
    if has_ffmpeg {
        generate_av_clip(
            &source.root.join("media/clip.mkv"),
            &[(0, 800, 440.0), (1600, 2400, 660.0)],
        );
        source.write(
            "media/clip.srt",
            sidecar_srt("lantern in the mist", "another lantern").as_bytes(),
        );
    }
    source.write("spine/hero.json", spine_fixture_json().as_bytes());
    source.write("spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    source.write("spine/page1.png", &texture_png(64, 32));
    source.write("spine/page2.png", &texture_png(64, 32));
    source.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png").as_bytes(),
    );
    source.write("models/hero_tex.png", &texture_png(16, 16));
    source.write("scratch/scratch.png", &seeded_png(64, 64, 41));

    let mut items = Vec::new();
    if historical_seed.is_none() {
        items.push(item_with(
            "a/upward_burst.png",
            Some("/legacy/A"),
            Some(metadata_fields(
                "向上爆发",
                "灰白能量从下向上展开的序列",
                "向上爆发系列，灰白能量从底部向上展开。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(samples::sample_frame_structure(SampleCode::A)),
            None,
        ));
        items.push(item_with(
            "d/upward_burst.png",
            Some("/legacy/D"),
            Some(metadata_fields(
                "向上爆发",
                "向上爆发静态图",
                "同名静态图，图案从下向上展开，全部不透明。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(samples::sample_frame_structure(SampleCode::D)),
            None,
        ));
    }
    items.push(item_with(
        "effects/peer.png",
        Some("/effects/peer"),
        Some(metadata_fields(
            "向上爆发 变体",
            "向上爆发灰白变体序列",
            "向上爆发变体，隐秘描述标记仅描述可见。",
            SERIES,
            &["向上爆发", "灰白", "爆发"],
        )),
        Some(grid_frame_structure(
            2,
            1,
            [64, 64],
            vec!["f00", "f01"],
            12.0,
            true,
            None,
        )),
        None,
    ));
    if has_ffmpeg {
        items.push(item_with(
            "media/clip.mkv",
            Some("/audio/clip"),
            Some(metadata_fields(
                "向上爆发 音效片段",
                "配套音频与画面片段",
                "向上爆发配套音效，含两段对白。",
                SERIES,
                &["向上爆发", "特效", "音频"],
            )),
            None,
            Some(vec![file_spec(
                FileRole::Subtitle,
                "media/clip.srt",
                Some("clip.srt"),
            )]),
        ));
    }
    items.push(item_with(
        "spine/hero.json",
        Some("/models/spine"),
        Some(metadata_fields(
            "英雄动作集",
            "Spine 图集与动作素材",
            "图集动作素材，可供游戏工程加载。",
            SERIES,
            &["动作", "图集", "特效"],
        )),
        None,
        Some(vec![
            file_spec(
                FileRole::AtlasMetadata,
                "spine/hero.atlas",
                Some("hero.atlas"),
            ),
            file_spec(FileRole::Texture, "spine/page1.png", Some("page1.png")),
            file_spec(FileRole::Texture, "spine/page2.png", Some("page2.png")),
        ]),
    ));
    items.push(item_with(
        "models/hero.gltf",
        Some("/models/gltf"),
        Some(metadata_fields(
            "英雄模型",
            "glTF 模型素材",
            "3D 模型素材。",
            SERIES,
            &["模型", "特效"],
        )),
        None,
        Some(vec![file_spec(
            FileRole::Texture,
            "models/hero_tex.png",
            Some("hero_tex.png"),
        )]),
    ));
    items.push(item_with(
        "scratch/scratch.png",
        Some("/scratch/item"),
        Some(metadata_fields(
            "临时回收站样本",
            "用于回收站变化的临时素材",
            "临时样本。",
            "series-scratch",
            &["临时"],
        )),
        Some(single_structure()),
        None,
    ));
    let imported = import_plan_map(&mut source, items);
    let (effect_asset, effect_v1) = match &historical_seed {
        Some(seed) => {
            let effect = asset_by_code(seed, "A");
            let old_job = source
                .admin
                .jobs_get(&GetJobParams {
                    job_id: seed.old_job_id.clone(),
                })
                .expect("historical old job preserved");
            assert_eq!(old_job.status, JobStatus::Succeeded);
            (effect.asset_id.clone(), effect.version_id.clone())
        }
        None => imported["a/upward_burst.png"].clone(),
    };
    let hidden_asset = match &historical_seed {
        Some(seed) => asset_by_code(seed, "D").asset_id.clone(),
        None => imported["d/upward_burst.png"].0.clone(),
    };
    let (peer_asset, _peer_version) = imported["effects/peer.png"].clone();
    let clip = if has_ffmpeg {
        Some(imported["media/clip.mkv"].clone())
    } else {
        None
    };
    let (spine_asset, spine_version) = imported["spine/hero.json"].clone();
    let (gltf_asset, _gltf_version) = imported["models/hero.gltf"].clone();
    let (scratch_asset, scratch_version) = imported["scratch/scratch.png"].clone();
    let original_effect_blob = source
        .get_asset(&effect_asset)
        .version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .expect("effect primary ref")
        .blob_sha256
        .clone();
    let spine_blob = source
        .get_asset(&spine_asset)
        .version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .expect("spine primary ref")
        .blob_sha256
        .clone();

    let mut expected_series_ids = vec![
        effect_asset.clone(),
        hidden_asset.clone(),
        peer_asset.clone(),
        spine_asset.clone(),
        gltf_asset.clone(),
    ];
    if let Some((clip_id, _)) = &clip {
        expected_series_ids.push(clip_id.clone());
    }
    let expected_series_refs: Vec<&str> = expected_series_ids.iter().map(String::as_str).collect();
    wait_search_ids(
        &mut source.admin,
        None,
        SearchFilters {
            series: Some(SERIES.to_string()),
            ..SearchFilters::default()
        },
        &expected_series_refs,
    );

    // Target library (same tenant) and a second tenant with the same query
    // and asset names but its own Core and library.
    let mut target = Workspace::start();
    target.write("target/effect.png", &seeded_png(128, 64, 13));
    let (target_effect, target_effect_version) = import_plan_map(
        &mut target,
        vec![item_with(
            "target/effect.png",
            Some("/target/effect"),
            Some(metadata_fields(
                "向上爆发 目标库样本",
                "目标库中的同系列特效",
                "目标库样本描述。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(grid_frame_structure(
                2,
                1,
                [64, 64],
                vec!["f00", "f01"],
                12.0,
                true,
                None,
            )),
            None,
        )],
    )["target/effect.png"]
        .clone();
    wait_search_ids(
        &mut target.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[target_effect.as_str()],
    );

    let mut tenant_b = Workspace::start();
    tenant_b.write("tb/effect.png", &seeded_png(128, 64, 29));
    let (tenant_b_asset, tenant_b_version) = import_plan_map(
        &mut tenant_b,
        vec![item_with(
            "tb/effect.png",
            Some("/tenant-b/effect"),
            Some(metadata_fields(
                "向上爆发 租户乙样本",
                "租户乙的同系列特效",
                "租户乙样本描述。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(grid_frame_structure(
                2,
                1,
                [64, 64],
                vec!["f00", "f01"],
                12.0,
                true,
                None,
            )),
            None,
        )],
    )["tb/effect.png"]
        .clone();
    wait_search_ids(
        &mut tenant_b.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[tenant_b_asset.as_str()],
    );

    let hub_dir = source.tmp_path("hub");
    let hub_a = Hub::with_tenant(&hub_dir, TENANT_A);
    let hub_b = Hub::with_tenant(&hub_dir, TENANT_B);
    hub_a
        .library_add(
            "source",
            &source.library.to_string_lossy(),
            &source.runtime.to_string_lossy(),
            Some("source library".to_string()),
            None,
        )
        .expect("register source");
    hub_a
        .library_add(
            "target",
            &target.library.to_string_lossy(),
            &target.runtime.to_string_lossy(),
            Some("target library".to_string()),
            None,
        )
        .expect("register target");
    hub_b
        .library_add(
            "tenant-b-lib",
            &tenant_b.library.to_string_lossy(),
            &tenant_b.runtime.to_string_lossy(),
            Some("tenant b library".to_string()),
            None,
        )
        .expect("register tenant b");
    assert_eq!(
        source
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .as_deref(),
        Some(TENANT_A)
    );
    assert_eq!(
        target
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .as_deref(),
        Some(TENANT_A)
    );
    assert_eq!(
        tenant_b
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .as_deref(),
        Some(TENANT_B)
    );
    let source_libs = hub_a.library_list().expect("source libraries").libraries;
    let source_aliases: HashSet<String> = source_libs
        .iter()
        .map(|record| record.alias.clone())
        .collect();
    assert_eq!(
        source_aliases,
        HashSet::from(["source".to_string(), "target".to_string()])
    );
    let b_libs = hub_b.library_list().expect("tenant b libraries").libraries;
    assert_eq!(b_libs.len(), 1);
    assert_eq!(b_libs[0].alias, "tenant-b-lib");
    assert_eq!(b_libs[0].tenant_id, TENANT_B);

    // Access rules: the AI principal reads a selected subset and field set;
    // hidden asset D is never granted. Rights facts are configured by admin.
    let mut allowed_ids = vec![
        effect_asset.clone(),
        peer_asset.clone(),
        spine_asset.clone(),
        gltf_asset.clone(),
        scratch_asset.clone(),
    ];
    if let Some((clip_id, _)) = &clip {
        allowed_ids.push(clip_id.clone());
    }
    let allowed_fields = [
        "title",
        "summary",
        "description",
        "tags",
        "series",
        "category",
        "license_scope",
        "valid_from",
        "valid_until",
        "review_status",
    ];
    let ai_rule_source = allow_assets_with_fields(
        &mut source.admin,
        AI_PRINCIPAL,
        &allowed_ids,
        &allowed_fields,
    );
    assert_eq!(ai_rule_source.access_generation, 1);
    let _ai_rule_target = allow_assets_with_fields(
        &mut target.admin,
        AI_PRINCIPAL,
        std::slice::from_ref(&target_effect),
        &allowed_fields,
    );
    revise_rights(
        &mut source.admin,
        &effect_asset,
        1,
        &[
            ("license_scope", rights_update(true, Some("commercial"))),
            (
                "valid_from",
                rights_update(true, Some("2026-01-01T00:00:00Z")),
            ),
            (
                "valid_until",
                rights_update(true, Some("2027-12-31T00:00:00Z")),
            ),
            ("review_status", rights_update(true, Some("accepted"))),
            (
                "responsible_party",
                rights_update(true, Some("rights-team")),
            ),
            (
                "source_credential",
                rights_update(true, Some("credential-secret")),
            ),
            ("note", rights_update(true, Some("private rights note"))),
        ],
    );
    if let Some((clip_id, _)) = &clip {
        revise_rights(
            &mut source.admin,
            clip_id,
            1,
            &[
                ("license_scope", rights_update(true, Some("internal"))),
                (
                    "valid_until",
                    rights_update(true, Some("2027-06-30T00:00:00Z")),
                ),
                ("review_status", rights_update(true, Some("unreviewed"))),
                ("responsible_party", rights_update(true, Some("audio-team"))),
                ("note", rights_update(true, Some("audio private note"))),
            ],
        );
    }

    // Tenant B runs its own searches, candidate set and export concurrently on
    // the same hub directory with its own tenant scope.
    let hub_dir_for_b = hub_dir.clone();
    let tenant_b_asset_for_main = tenant_b_asset.clone();
    let source_id_set = HashSet::from([
        effect_asset.clone(),
        peer_asset.clone(),
        hidden_asset.clone(),
        target_effect.clone(),
        spine_asset.clone(),
        gltf_asset.clone(),
    ]);
    let tenant_b_thread = std::thread::spawn(move || -> TenantBOutcome {
        let mut tb = tenant_b;
        let hub_b = Hub::with_tenant(&hub_dir_for_b, TENANT_B);
        let tenant_id = tb
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .unwrap_or_default();
        let search = wait_search_ids(
            &mut tb.admin,
            Some("向上爆发"),
            SearchFilters::default(),
            &[tenant_b_asset.as_str()],
        );
        assert!(
            search
                .items
                .iter()
                .all(|card| card.asset_id == tenant_b_asset)
        );
        let hub_search = hub_b
            .search(HubSearchParams {
                query: Some("向上爆发".to_string()),
                filters: SearchFilters::default(),
                limit: Some(10),
                cursor: None,
                libraries: None,
                principal: None,
                preview: None,
                result_level: None,
            })
            .expect("tenant b hub search");
        let (_, _token, mut tb_ai) = issue_session(
            &mut tb.admin,
            &tb.runtime,
            PrincipalKind::Ai,
            "tenant-b-ai",
            CapabilityTier::ReadOnly,
            "mcp",
        );
        let candidates = tb_ai
            .candidates_create(
                &CandidatesCreateParams {
                    name: Some("tenant-b-candidates".to_string()),
                    items: Some(vec![CandidateRefInput {
                        asset_id: tenant_b_asset.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: Some("f00".to_string()),
                    }]),
                    ..Default::default()
                },
                None,
            )
            .expect("tenant b candidate set");
        let export = export_and_verify(
            &mut tb,
            &tenant_b_asset,
            Some(&tenant_b_version),
            frames_spec(),
            "tenant-b-frames",
        );
        assert_eq!(export.success_count, 1);
        TenantBOutcome {
            tenant_id,
            asset_id: tenant_b_asset.clone(),
            version_id: tenant_b_version.clone(),
            hub_search_aliases: hub_search
                .items
                .iter()
                .map(|item| item.library_alias.clone())
                .collect(),
            hub_search_asset_ids: hub_search
                .items
                .iter()
                .map(|item| item.card.asset_id.clone())
                .collect(),
            candidate_set_id: candidates.candidate_set_id.clone(),
            export_delivery_id: export.delivery_id.clone(),
            export_manifest_sha: export.manifest_sha256.clone(),
            export_outputs: export.items[0].output_count,
        }
    });

    JointState {
        source,
        target,
        tenant_b_thread: Some(tenant_b_thread),
        source_library_id,
        effect_asset,
        effect_v1,
        hidden_asset,
        peer_asset,
        clip,
        spine_asset,
        spine_version,
        gltf_asset,
        scratch_asset,
        scratch_version,
        target_effect,
        target_effect_version,
        tenant_b_asset_for_main,
        original_effect_blob,
        spine_blob,
        expected_series_ids,
        allowed_ids,
        ai_rule_source,
        source_id_set,
        hub_a,
        hub_b,
        ai_token: String::new(),
        observer_token: String::new(),
        observer_cursor: 0,
        ai_cursor: 0,
        ai_set_id: String::new(),
        operator_set_id: String::new(),
        operator: None,
        reviewer: None,
        stub: None,
        ai_principal: None,
        ai: None,
        effect_v3: String::new(),
        restored_ws: None,
        restored_path: PathBuf::new(),
        restored_runtime: PathBuf::new(),
        first_job: String::new(),
    }
}
