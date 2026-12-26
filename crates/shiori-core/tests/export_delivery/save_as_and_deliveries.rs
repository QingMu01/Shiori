use super::support::*;
use super::*;

#[test]
fn save_as_scopes_metadata_derivation_blob_reuse_and_multifile() {
    let workspace = make_workspace();
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root, &[SampleCode::A, SampleCode::D]);
    let (a_asset, a_version) = imported.get("A").unwrap().clone();
    let (d_asset, d_version) = imported.get("D").unwrap().clone();
    let before_count = asset_count(&workspace.library);

    // Scope all on a frame sequence preserves slots, sequences and derived_from.
    let params = SaveAsParams {
        asset_id: a_asset.clone(),
        version_id: None,
        selection: Some(SaveAsSelection {
            scope: Some(SelectionScope::All),
            sequence: None,
            frame_keys: None,
            timing: None,
            timed: None,
        }),
        placement: Some(Placement {
            path: "/saved/a".to_string(),
        }),
        metadata: Some(json!({
            "title": "另存标题",
            "tags": ["upward_burst", " 新标签 "],
            "applicable_scenes": ["受击反馈"]
        })),
        delivery_id: None,
        delivery_item_index: None,
    };
    let submit = admin
        .assets_save_as(&params, Some("save-as-key-1"))
        .expect("save_as submit");
    assert_eq!(submit.status, JobStatus::Queued);
    let result = wait_save_as_job(&mut admin, &submit.job_id);
    assert_eq!(result.source_asset_id, a_asset);
    assert_eq!(result.source_version_id, a_version);
    assert_eq!(result.asset_class, AssetClass::FrameSequence);
    assert_eq!(result.frame_count, 8);
    assert_eq!(result.file_count, 8);
    assert_eq!(result.created_blob_count, 8);
    assert!(result.total_bytes > 0);
    assert_eq!(asset_count(&workspace.library), before_count + 1);

    let original = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(original.current_version_id, a_version);
    assert_eq!(original.metadata.fields.title.as_deref(), Some("向上爆发"));

    let saved = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(saved.placement.path, "/saved/a");
    assert_eq!(saved.metadata_revision, 1);
    assert_eq!(saved.metadata.fields.title.as_deref(), Some("另存标题"));
    assert_eq!(
        saved.metadata.fields.tags,
        vec!["向上爆发".to_string(), "新标签".to_string()]
    );
    assert_eq!(saved.metadata.fields.applicable_scenes, vec!["受击反馈"]);
    assert_eq!(
        saved.metadata.fields.relations,
        vec![RelationRef {
            kind: RelationKind::DerivedFrom,
            asset_id: a_asset.clone(),
        }]
    );
    let relations_source = saved.metadata.field_sources.get("relations").unwrap();
    assert_eq!(relations_source.kind, FieldSourceKind::Admin);
    assert_eq!(relations_source.review_status, Some(ReviewStatus::Accepted));
    assert_eq!(
        relations_source.based_on_version_id.as_deref(),
        Some(result.version_id.as_str())
    );
    assert_eq!(saved.metadata.history.len(), 1);
    let changes = &saved.metadata.history[0].changes;
    let changed_fields: Vec<&str> = changes.iter().map(|change| change.field.as_str()).collect();
    assert_eq!(changed_fields, vec!["title", "applicable_scenes", "tags"]);
    assert_eq!(changes[2].after, json!(["向上爆发", "新标签"]));
    let derivation = saved.derivation.expect("derivation");
    assert_eq!(derivation.source_asset_id, a_asset);
    assert_eq!(derivation.source_version_id, a_version);
    assert_eq!(derivation.selection, json!({"scope": "all"}));
    assert_eq!(derivation.processor.id, "shiori-save-as");
    assert_eq!(derivation.processor.version, "1");
    assert_eq!(derivation.params, json!({"format": "png"}));
    assert!(derivation.source_delivery_id.is_none());
    let version = &saved.version;
    assert_eq!(version.version_number, 1);
    assert_eq!(version.origin, VersionOrigin::Import);
    assert_eq!(version.asset_id, result.asset_id);
    assert_eq!(version.version_id, result.version_id);
    assert_eq!(version.frame_map.mode, FrameStructureMode::Files);
    let frames = &version.frame_map.frames;
    assert_eq!(frames.len(), 8);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(frame.key, format!("f{index:02}"));
        assert_eq!(frame.index, index as u32);
        assert_eq!(
            frame.rect,
            Rect {
                x: 0,
                y: 0,
                width: 64,
                height: 64
            }
        );
        assert_eq!(frame.empty, index == 7);
        if index == 0 {
            assert_eq!(frame.source_file, FileRole::Primary);
            assert_eq!(frame.source_file_ordinal, 0);
        } else {
            assert_eq!(frame.source_file, FileRole::Attachment);
            assert_eq!(frame.source_file_ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(version.file_refs.len(), 8);
    for (index, file_ref) in version.file_refs.iter().enumerate() {
        assert_eq!(file_ref.name, format!("frame-{index:04}.png"));
        assert_eq!(file_ref.mime, "image/png");
        assert!(file_ref.size_bytes > 0);
        assert!(file_ref.technical_facts.is_some());
        if index == 0 {
            assert_eq!(file_ref.role, FileRole::Primary);
        } else {
            assert_eq!(file_ref.role, FileRole::Attachment);
            assert_eq!(file_ref.ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(version.technical_facts.source_width, 64);
    assert_eq!(version.technical_facts.source_height, 64);
    assert_eq!(version.sequences.len(), 1);
    assert_eq!(version.sequences[0].name, "default");
    assert_eq!(
        version.sequences[0].frames,
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06"]
    );
    assert_eq!(version.sequences[0].fps, Some(12.0));
    assert!(!version.sequences[0].loop_play);
    assert_eq!(version.default_sequence.as_deref(), Some("default"));
    assert_eq!(version.frame_structure_summary.slot_count, 8);
    assert_eq!(version.frame_structure_summary.empty_slot_count, 1);

    // The empty slot PNG is fully transparent with the §9.3 pixel digest.
    let empty_ref = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Attachment && file_ref.ordinal == 6)
        .unwrap();
    let blob_bytes = fs::read(
        workspace
            .library
            .join("blobs")
            .join(&empty_ref.blob_sha256[..2])
            .join(&empty_ref.blob_sha256[2..4])
            .join(&empty_ref.blob_sha256),
    )
    .unwrap();
    let empty_decoded = decode_png_bytes(&blob_bytes).unwrap();
    assert!(empty_decoded.rgba.iter().all(|byte| *byte == 0));
    assert_eq!(sha256_hex(&empty_decoded.rgba), SAMPLE_PIXEL_HASHES[7]);

    // Created event carries source metadata; no version_created event for the child.
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .unwrap()
        .events;
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "asset.created"
                && event.data["asset_id"] == json!(result.asset_id)
                && event.data["version_id"] == json!(result.version_id)
                && event.data["asset_class"] == json!("frame_sequence")
                && event.data["source_asset_id"] == json!(a_asset)
                && event.data["source_version_id"] == json!(a_version))
    );
    assert!(
        !events
            .iter()
            .any(|event| event.event_type == "asset.version_created"
                && event.data["asset_id"] == json!(result.asset_id))
    );
    let commit_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.save_as.commit".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(commit_audit.events.len(), 1);
    let submit_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.save_as".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(submit_audit.events.len(), 1);

    // Idempotent replay returns the same job_id even after terminal state.
    let replayed = admin
        .assets_save_as(&params, Some("save-as-key-1"))
        .expect("replay save_as");
    assert_eq!(replayed.job_id, submit.job_id);
    let mut other = params.clone();
    other.placement = Some(Placement {
        path: "/saved/other".to_string(),
    });
    let error = expect_api_error(admin.assets_save_as(&other, Some("save-as-key-1")));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    save_as_reuses_blobs_on_identical_bytes(
        &mut admin,
        &workspace,
        &a_asset,
        before_count,
        result.total_bytes,
    );
    save_as_sequence_scope_preserves_inherited_timing(&mut admin, &a_asset);
    save_as_frames_scope_with_timing_and_pivot(&mut admin, &a_asset);
    save_as_frames_scope_inherits_default_timing(&mut admin, &a_asset);
    save_as_static_image_stays_single(&mut admin, &d_asset, &d_version);
    save_as_multifile_preserves_files(&mut admin, &workspace, &import_root);
    let _ = a_version;
    proc.stop();
}

fn save_as_reuses_blobs_on_identical_bytes(
    admin: &mut ApiClient,
    workspace: &Workspace,
    a_asset: &str,
    before_count: i64,
    expected_total_bytes: u64,
) {
    // Reusing identical frame bytes reuses blobs.
    let reuse = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.to_owned(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::All),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: None,
                }),
                placement: Some(Placement {
                    path: "/saved/b".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as reuse");
    let reuse_result = wait_save_as_job(admin, &reuse.job_id);
    assert_eq!(reuse_result.created_blob_count, 0);
    assert_eq!(reuse_result.total_bytes, expected_total_bytes);
    assert_eq!(asset_count(&workspace.library), before_count + 2);
}

fn save_as_sequence_scope_preserves_inherited_timing(admin: &mut ApiClient, a_asset: &str) {
    // Scope sequence preserves the selected sequence and inherited timing.
    let seq_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.to_owned(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Sequence),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: None,
                }),
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as sequence");
    let seq_result = wait_save_as_job(admin, &seq_submit.job_id);
    assert_eq!(seq_result.frame_count, 7);
    assert_eq!(seq_result.file_count, 7);
    let seq_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seq_result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(seq_asset.version.frame_map.frames.len(), 7);
    assert_eq!(
        seq_asset.version.sequences[0].frames,
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06"]
    );
    let seq_derivation = seq_asset.derivation.expect("derivation");
    assert_eq!(seq_derivation.selection["scope"], json!("sequence"));
    assert_eq!(seq_derivation.selection["sequence"], json!("default"));
    assert_eq!(
        seq_derivation.selection["timing"]["fps"].as_f64(),
        Some(12.0)
    );
    assert_eq!(seq_derivation.selection["timing"]["loop"], json!(false));
}

fn save_as_frames_scope_with_timing_and_pivot(admin: &mut ApiClient, a_asset: &str) {
    // Scope frames with explicit timing and pivot.
    let frames_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.to_owned(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Frames),
                    sequence: None,
                    frame_keys: Some(vec!["f02".to_string(), "f00".to_string()]),
                    timing: Some(SaveAsTiming {
                        fps: Some(24.0),
                        frame_durations_ms: None,
                        loop_play: true,
                        pivot: Some(Point { x: 10, y: 20 }),
                    }),
                    timed: None,
                }),
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as frames");
    let frames_result = wait_save_as_job(admin, &frames_submit.job_id);
    assert_eq!(frames_result.frame_count, 2);
    assert_eq!(frames_result.file_count, 2);
    let frames_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: frames_result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(frames_asset.version.frame_map.frames[0].key, "f02");
    assert_eq!(frames_asset.version.frame_map.frames[1].key, "f00");
    assert_eq!(frames_asset.version.sequences.len(), 1);
    assert_eq!(frames_asset.version.sequences[0].name, "default");
    assert_eq!(frames_asset.version.sequences[0].frames, vec!["f02", "f00"]);
    assert_eq!(frames_asset.version.sequences[0].fps, Some(24.0));
    assert!(frames_asset.version.sequences[0].loop_play);
    assert_eq!(
        frames_asset.version.sequences[0].pivot,
        Some(Point { x: 10, y: 20 })
    );
    assert_eq!(
        frames_asset.version.default_sequence.as_deref(),
        Some("default")
    );
    let frames_derivation = frames_asset.derivation.expect("derivation");
    assert_eq!(
        frames_derivation.selection["frame_keys"],
        json!(["f02", "f00"])
    );
    assert_eq!(
        frames_derivation.selection["timing"]["fps"].as_f64(),
        Some(24.0)
    );
    assert_eq!(frames_derivation.selection["timing"]["loop"], json!(true));
    assert_eq!(
        frames_derivation.selection["timing"]["pivot"],
        json!({"x": 10, "y": 20})
    );
}

fn save_as_frames_scope_inherits_default_timing(admin: &mut ApiClient, a_asset: &str) {
    // Scope frames without timing inherits the source default sequence fps.
    let inherited = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.to_owned(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Frames),
                    sequence: None,
                    frame_keys: Some(vec!["f01".to_string()]),
                    timing: None,
                    timed: None,
                }),
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as inherit timing");
    let inherited_result = wait_save_as_job(admin, &inherited.job_id);
    let inherited_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: inherited_result.asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(inherited_asset.version.sequences[0].fps, Some(12.0));
    assert!(!inherited_asset.version.sequences[0].loop_play);
}

fn save_as_static_image_stays_single(admin: &mut ApiClient, d_asset: &str, d_version: &str) {
    // Scope all on a static image stays a static single-frame asset.
    let static_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: d_asset.to_owned(),
                version_id: Some(d_version.to_owned()),
                selection: None,
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as static");
    let static_result = wait_save_as_job(admin, &static_submit.job_id);
    assert_eq!(static_result.asset_class, AssetClass::StaticImage);
    assert_eq!(static_result.frame_count, 1);
    assert_eq!(static_result.file_count, 1);
    let static_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: static_result.asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(
        static_asset.version.frame_map.mode,
        FrameStructureMode::Single
    );
    assert_eq!(static_asset.version.frame_map.frames.len(), 1);
    assert_eq!(static_asset.version.frame_map.frames[0].key, "f00");
    assert_eq!(
        static_asset.version.frame_map.frames[0].rect,
        Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64
        }
    );
    assert_eq!(static_asset.version.file_refs.len(), 1);
    assert_eq!(static_asset.version.file_refs[0].name, "frame-0000.png");
    assert_eq!(static_asset.version.file_refs[0].role, FileRole::Primary);
    assert!(static_asset.version.sequences.is_empty());
    assert_eq!(static_asset.version.default_sequence, None);
    assert_eq!(
        static_asset.derivation.unwrap().selection,
        json!({"scope": "all"})
    );
}

fn save_as_multifile_preserves_files(
    admin: &mut ApiClient,
    workspace: &Workspace,
    import_root: &str,
) {
    // Multi-file source version preserves per-frame source files as new PNGs.
    let (multi_asset, _multi_version) = import_custom(
        admin,
        import_root,
        ImportManifestItem {
            source: "a/upward_burst.png".to_string(),
            files: Some(vec![FileSpec {
                role: FileRole::Attachment,
                source: "d/upward_burst.png".to_string(),
                name: Some("overlay.png".to_string()),
            }]),
            metadata: Some(samples::sample_metadata(SampleCode::A)),
            placement: None,
            frame_structure: Some(FrameStructureSpec {
                mode: FrameStructureMode::Files,
                grid: None,
                empty_keys: None,
                frames: Some(vec![
                    FrameSpec {
                        key: "p0".to_string(),
                        source_file: Some(FileRole::Primary),
                        source_file_ordinal: Some(0),
                        rect: Some(Rect {
                            x: 0,
                            y: 0,
                            width: 64,
                            height: 64,
                        }),
                        rotated: None,
                        trim: None,
                        source_size: None,
                        pivot: None,
                        empty: None,
                    },
                    FrameSpec {
                        key: "overlay".to_string(),
                        source_file: Some(FileRole::Attachment),
                        source_file_ordinal: Some(0),
                        rect: Some(Rect {
                            x: 0,
                            y: 0,
                            width: 64,
                            height: 64,
                        }),
                        rotated: None,
                        trim: None,
                        source_size: None,
                        pivot: None,
                        empty: None,
                    },
                ]),
                sequences: Some(vec![SequenceSpec {
                    name: "default".to_string(),
                    frames: vec!["p0".to_string(), "overlay".to_string()],
                    fps: Some(12.0),
                    frame_durations_ms: None,
                    loop_play: false,
                    pivot: None,
                }]),
            }),
        },
    );
    let multi_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: multi_asset.clone(),
                version_id: None,
                selection: None,
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as multifile");
    let multi_result = wait_save_as_job(admin, &multi_submit.job_id);
    assert_eq!(multi_result.frame_count, 2);
    assert_eq!(multi_result.file_count, 2);
    let multi_saved = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: multi_result.asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(
        multi_saved
            .version
            .frame_map
            .frames
            .iter()
            .map(|frame| frame.key.clone())
            .collect::<Vec<_>>(),
        vec!["p0", "overlay"]
    );
    assert_eq!(
        multi_saved.version.sequences[0].frames,
        vec!["p0", "overlay"]
    );
    assert_eq!(multi_saved.version.file_refs.len(), 2);
    retain_files(&multi_saved.version.file_refs, &workspace.library);
}

#[test]
fn save_as_validation_errors_and_delivery_source() {
    let workspace = make_workspace();
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root, &[SampleCode::A, SampleCode::D]);
    let (a_asset, a_version) = imported.get("A").unwrap().clone();
    let (d_asset, _) = imported.get("D").unwrap().clone();
    let before_count = asset_count(&workspace.library);

    let base = SaveAsParams {
        asset_id: a_asset.clone(),
        version_id: None,
        selection: None,
        placement: None,
        metadata: None,
        delivery_id: None,
        delivery_item_index: None,
    };
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            metadata: Some(json!({"relations": []})),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("relations"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            metadata: Some(json!({"collections": []})),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("collections"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            metadata: Some(json!({"bogus": 1})),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("bogus"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));

    for (selection, field, reason) in [
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec![]),
                timing: None,
                timed: None,
            },
            "selection.frame_keys",
            "empty_frame_keys",
        ),
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["f00".to_string(), "f00".to_string()]),
                timing: None,
                timed: None,
            },
            "selection.frame_keys",
            "duplicate_frame_key",
        ),
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["missing".to_string()]),
                timing: None,
                timed: None,
            },
            "selection.frame_keys",
            "unknown_frame_key",
        ),
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["f00".to_string()]),
                timing: Some(SaveAsTiming {
                    fps: None,
                    frame_durations_ms: Some(vec![10, 10]),
                    loop_play: false,
                    pivot: None,
                }),
                timed: None,
            },
            "selection.timing",
            "frame_durations_length_mismatch",
        ),
    ] {
        let error = expect_api_error(admin.assets_save_as(
            &SaveAsParams {
                selection: Some(selection),
                ..base.clone()
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!(field));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            asset_id: d_asset.clone(),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["f00".to_string()]),
                timing: None,
                timed: None,
            }),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("selection.timing"));
    assert_eq!(error.details["reason"], json!("timing_required"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            asset_id: d_asset.clone(),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Sequence),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: None,
            }),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("selection.scope"));
    assert_eq!(error.details["reason"], json!("sequence_not_available"));
    let error = expect_api_error(admin.call_value(
        "assets.save_as",
        json!({
            "asset_id": a_asset,
            "selection": {
                "scope": "frames",
                "frame_keys": ["f00"],
                "timing": {"fps": 12, "frame_durations_ms": [10], "loop": false}
            }
        }),
        None,
    ));
    assert_eq!(error.details["reason"], json!("timing_conflict"));

    // Placement conflicts are rejected at submit.
    let occupied = Placement {
        path: "/occupied".to_string(),
    };
    admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: d_asset.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: occupied.clone(),
                }],
            },
            None,
        )
        .unwrap();
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            placement: Some(occupied),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("placement_conflict"));
    assert_eq!(error.details["current_asset_id"], json!(d_asset));
    assert_eq!(asset_count(&workspace.library), before_count);

    // Trashed source assets are rejected.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: a_asset.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    let error = expect_api_error(admin.assets_save_as(&base, None));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("asset_not_active"));
    admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: a_asset.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();

    // A delivered export item can be recorded as the save-as source.
    let out_dir = workspace.out_roots.join("save-source");
    fs::create_dir_all(&out_dir).unwrap();
    let out_dir = fs::canonicalize(&out_dir).unwrap();
    let export_submit = admin
        .assets_export(&export_params(&out_dir, Some("delivery"), &a_asset), None)
        .unwrap();
    let export_job = wait_job(&mut admin, &export_submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    for (delivery_id, item_index) in [
        (Some(export_submit.delivery_id.clone()), None),
        (None, Some(0u32)),
    ] {
        let error = expect_api_error(admin.assets_save_as(
            &SaveAsParams {
                delivery_id,
                delivery_item_index: item_index,
                ..base.clone()
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["reason"], json!("missing_field"));
    }
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            asset_id: d_asset.clone(),
            delivery_id: Some(export_submit.delivery_id.clone()),
            delivery_item_index: Some(0),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("delivery_item_index"));
    assert_eq!(error.details["reason"], json!("delivery_item_mismatch"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            delivery_id: Some(export_submit.delivery_id.clone()),
            delivery_item_index: Some(1),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("out_of_range"));
    let with_delivery = admin
        .assets_save_as(
            &SaveAsParams {
                version_id: Some(a_version.clone()),
                delivery_id: Some(export_submit.delivery_id.clone()),
                delivery_item_index: Some(0),
                ..base.clone()
            },
            None,
        )
        .expect("save_as with delivery");
    let with_delivery_result = wait_save_as_job(&mut admin, &with_delivery.job_id);
    let saved = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: with_delivery_result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    let derivation = saved.derivation.unwrap();
    assert_eq!(
        derivation.source_delivery_id.as_deref(),
        Some(export_submit.delivery_id.as_str())
    );
    assert_eq!(derivation.source_delivery_item_index, Some(0));
    let db = open_db(&workspace.library);
    let (selection_json, params_json, source_delivery_id): (String, String, Option<String>) = db
        .query_row(
            "SELECT selection_json, params_json, source_delivery_id
             FROM asset_derivations WHERE child_asset_id = ?1",
            rusqlite::params![with_delivery_result.asset_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        selection_json,
        "{\"scope\":\"sequence\",\"sequence\":\"default\",\"timing\":{\"fps\":12,\"loop\":false}}"
    );
    assert_eq!(params_json, "{\"format\":\"png\"}");
    assert_eq!(
        source_delivery_id.as_deref(),
        Some(export_submit.delivery_id.as_str())
    );
    let _ = import_root;
    proc.stop();
}

#[test]
fn deliveries_visibility_pagination_and_gc_staging_cleanup() {
    let workspace = make_workspace();
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root, &[SampleCode::A]);
    let (asset_id, _) = imported.get("A").unwrap().clone();
    let out1 = workspace.out_roots.join("vis-out1");
    fs::create_dir_all(&out1).unwrap();
    let out1 = fs::canonicalize(&out1).unwrap();
    let out1_text = out1.to_string_lossy().into_owned();
    let admin_target = out1.join("admin-delivery").to_string_lossy().into_owned();
    let session_target = out1.join("session-delivery").to_string_lossy().into_owned();
    let session1 = issue_session(&mut admin, "vis-session1", CapabilityTier::FullContentWrite);
    let session2 = issue_session(&mut admin, "vis-session2", CapabilityTier::ReadOnly);
    let mut data1 = ApiClient::connect_data(&workspace.runtime, session1.token.clone()).unwrap();
    let mut data2 = ApiClient::connect_data(&workspace.runtime, session2.token.clone()).unwrap();

    let admin_submit = admin
        .assets_export(
            &export_params(&out1, Some("admin-delivery"), &asset_id),
            None,
        )
        .unwrap();
    assert_eq!(admin_submit.target_path, admin_target);
    let admin_job = wait_job(&mut admin, &admin_submit.job_id);
    assert_eq!(admin_job.status, JobStatus::Succeeded, "{admin_job:?}");
    let session_submit = data1
        .assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some("session-delivery".to_string()),
                spec: Some(export_spec(ExportMode::SourceFiles, None)),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .unwrap();
    assert_eq!(session_submit.target_path, session_target);
    let session_job = wait_job(&mut admin, &session_submit.job_id);
    assert_eq!(session_job.status, JobStatus::Succeeded, "{session_job:?}");

    let admin_list = admin
        .deliveries_list(&DeliveriesListParams::default())
        .unwrap();
    assert_eq!(admin_list.deliveries.len(), 2);
    assert!(
        admin_list
            .deliveries
            .iter()
            .any(|delivery| delivery.target_path == admin_target)
    );
    assert!(
        admin_list
            .deliveries
            .iter()
            .any(|delivery| delivery.target_path == session_target)
    );
    let list1 = data1
        .deliveries_list(&DeliveriesListParams::default())
        .unwrap();
    assert_eq!(list1.deliveries.len(), 2);
    let list2 = data2
        .deliveries_list(&DeliveriesListParams::default())
        .unwrap();
    assert_eq!(list2.deliveries.len(), 1);
    assert_eq!(list2.deliveries[0].delivery_id, admin_submit.delivery_id);
    let error = expect_api_error(data2.deliveries_get(&DeliveriesGetParams {
        delivery_id: session_submit.delivery_id.clone(),
        include_manifest: None,
    }));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.details.is_empty());
    let visible = data2
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: admin_submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(visible.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(visible.delivery.target_path, admin_target);
    assert!(visible.manifest_json.is_none());
    let with_manifest = data1
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: admin_submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert!(with_manifest.manifest_json.is_some());
    assert_eq!(
        with_manifest.delivery.manifest_sha256,
        Some(sha256_hex(
            with_manifest.manifest_json.as_ref().unwrap().as_bytes()
        ))
    );

    // Filters and cursor pagination.
    let delivered = admin
        .deliveries_list(&DeliveriesListParams {
            status: Some(DeliveryStatus::Delivered),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert_eq!(delivered.deliveries.len(), 2);
    let failed = admin
        .deliveries_list(&DeliveriesListParams {
            status: Some(DeliveryStatus::Failed),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert!(failed.deliveries.is_empty());
    let page1 = admin
        .deliveries_list(&DeliveriesListParams {
            limit: Some(1),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert_eq!(page1.deliveries.len(), 1);
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("cursor");
    let page2 = admin
        .deliveries_list(&DeliveriesListParams {
            limit: Some(1),
            cursor: Some(cursor.clone()),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert_eq!(page2.deliveries.len(), 1);
    assert!(!page2.has_more);
    assert_ne!(
        page1.deliveries[0].delivery_id,
        page2.deliveries[0].delivery_id
    );
    let error = expect_api_error(admin.deliveries_list(&DeliveriesListParams {
        limit: Some(1),
        status: Some(DeliveryStatus::Failed),
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("invalid_cursor"));
    let error = expect_api_error(admin.deliveries_list(&DeliveriesListParams {
        cursor: Some("not-a-cursor".to_string()),
        ..DeliveriesListParams::default()
    }));
    assert_eq!(error.details["reason"], json!("invalid_cursor"));
    let error = expect_api_error(admin.deliveries_list(&DeliveriesListParams {
        limit: Some(0),
        ..DeliveriesListParams::default()
    }));
    assert_eq!(error.details["reason"], json!("out_of_range"));
    let error = expect_api_error(admin.deliveries_get(&DeliveriesGetParams {
        delivery_id: uuid::Uuid::new_v4().to_string(),
        include_manifest: None,
    }));
    assert_eq!(error.code, ErrorCode::NotFound);

    // GC removes terminal delivery staging directories and terminal job
    // derived directories while preserving active delivery staging.
    let terminal_staging = out1.join(format!(".shiori-export-{}.tmp", session_submit.delivery_id));
    fs::create_dir_all(&terminal_staging).unwrap();
    let active_id = uuid::Uuid::new_v4().to_string();
    let active_staging = out1.join(format!(".shiori-export-{active_id}.tmp"));
    fs::create_dir_all(&active_staging).unwrap();
    let active_target = out1.join("active-target").to_string_lossy().into_owned();
    {
        let db = open_db(&workspace.library);
        db.execute(
            "INSERT INTO export_deliveries(
                delivery_id, job_id, owner_kind, owner_session_id, library_visible,
                root_id, target_relative_path, target_path, status,
                manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                processor_id, processor_version, item_count, output_count, total_bytes,
                created_at, started_at, delivered_at, failed_at, error_json
             ) VALUES (?1, ?2, 'admin', NULL, 1, '', ?3, ?3, 'running',
                       NULL, NULL, NULL, NULL, 'shiori-export-frames', '1', 1, 0, 0,
                       '2026-12-19T12:00:00Z', '2026-12-19T12:00:01Z', NULL, NULL, NULL)",
            rusqlite::params![active_id, uuid::Uuid::new_v4().to_string(), active_target,],
        )
        .unwrap();
    }
    let terminal_job_dir = workspace
        .library
        .join("derived/jobs/export")
        .join(&session_submit.job_id);
    fs::create_dir_all(&terminal_job_dir).unwrap();
    let gc = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .unwrap();
    assert_eq!(gc.removed_export_staging, Some(1), "gc result: {gc:?}");
    assert!(!terminal_staging.exists());
    assert!(active_staging.exists(), "active staging must be protected");
    assert!(!terminal_job_dir.exists());
    proc.stop();
}
