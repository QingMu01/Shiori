//! Batch snapshot loading: search/facets parity, content profiles/units,
//! rights, derived features and batched preview processing state.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::Value;
use shiori_api::{
    AccessCollectionScope, AccessEffect, AccessFieldScope, AccessResourceScope,
    AccessRuleSetParams, AddImportRootParams, AdminRightsReviseParams, ApiClient, CapabilityTier,
    ClientError, CollectionOperation, CollectionsUpdateParams, ErrorCode, FacetsListParams,
    GetJobParams, ImportCommitParams, ImportManifest, ImportManifestItem, ImportPlanParams,
    IssueSessionParams, JobResult, JobStatus, MetadataFields, Placement, PrincipalKind,
    PrincipalRef, ProcessingState, RightsFieldUpdate, SearchFilters, SearchParams,
};
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

struct CoreProc {
    child: Child,
    runtime: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let mut command = Command::new(core_bin());
        command
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file));
        let mut proc = Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        };
        let client = proc.wait_ready();
        (proc, client)
    }

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&self.runtime)
                && client.admin_server_info().is_ok()
            {
                return client;
            }
            if Instant::now() >= deadline {
                panic!("core did not become ready in time");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if self.child.try_wait().expect("try_wait").is_some() {
                self.finished = true;
                break;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                self.finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for CoreProc {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    samples_root: PathBuf,
}

fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    let notes_dir = samples_root.join("notes");
    fs::create_dir_all(&notes_dir).expect("create notes dir");
    fs::write(
        notes_dir.join("guide.md"),
        "# Guide\n\nzephyrquartz internal manual\n",
    )
    .expect("write markdown sample");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        samples_root,
    }
}

fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("condition not met before timeout");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job:?}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn wait_index_ready(library: &Path, expected_docs: i64) {
    wait_until(Duration::from_secs(15), || {
        let db = open_db(library);
        count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) == 0
            && count(&db, "SELECT COUNT(*) FROM search_documents") == expected_docs
    });
}

fn add_root(admin: &mut ApiClient, root: &Path) -> String {
    admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

fn issue_session(
    admin: &mut ApiClient,
    subject: &str,
    tier: CapabilityTier,
) -> shiori_api::IssueSessionResult {
    admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: subject.to_string(),
                display_name: Some(format!("{subject}-display")),
            },
            adapter: "mcp".to_string(),
            client_name: Some(format!("{subject}-client")),
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session")
}

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> shiori_api::ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn import_manifest(admin: &mut ApiClient, root_id: &str, manifest: ImportManifest) -> Vec<String> {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                manifest,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    assert_eq!(plan.failure_count, 0, "plan failures: {:?}", plan.items);
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "import job: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    result
        .items
        .into_iter()
        .map(|item| item.asset_id.expect("asset id"))
        .collect()
}

fn sample_item(code: SampleCode, metadata: MetadataFields, placement: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: code.relative_path().to_string(),
        files: None,
        metadata: Some(metadata),
        placement: Some(Placement {
            path: placement.to_string(),
        }),
        frame_structure: Some(samples::sample_frame_structure(code)),
    }
}

fn value_map(field: &shiori_api::FacetField) -> BTreeMap<String, u64> {
    field
        .values
        .iter()
        .map(|value| (value.value.clone(), value.count))
        .collect()
}

fn field<'a>(facets: &'a shiori_api::FacetsListResult, name: &str) -> &'a shiori_api::FacetField {
    facets
        .fields
        .iter()
        .find(|field| field.name == name)
        .unwrap_or_else(|| panic!("missing facet field {name}: {:?}", facets.fields))
}

#[test]
fn snapshot_batching_preserves_search_facets_content_rights_and_preview_states() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let manifest = ImportManifest {
        items: vec![
            sample_item(
                SampleCode::A,
                MetadataFields {
                    title: Some("KryptonAlpha".to_string()),
                    summary: Some("visible alpha summary".to_string()),
                    series: Some("series-alpha".to_string()),
                    tags: vec!["alpha".to_string(), "shared".to_string()],
                    ..MetadataFields::default()
                },
                "/team/a",
            ),
            sample_item(
                SampleCode::B,
                MetadataFields {
                    title: Some("KryptonBeta".to_string()),
                    summary: Some("visible betaword summary".to_string()),
                    series: Some("series-beta".to_string()),
                    tags: vec!["beta".to_string(), "shared".to_string()],
                    ..MetadataFields::default()
                },
                "/team/b",
            ),
            sample_item(
                SampleCode::C,
                MetadataFields {
                    title: Some("KryptonGamma".to_string()),
                    summary: Some("visible gamma summary".to_string()),
                    series: Some("series-gamma".to_string()),
                    tags: vec!["gamma".to_string(), "shared".to_string()],
                    ..MetadataFields::default()
                },
                "/other/c",
            ),
            sample_item(
                SampleCode::D,
                MetadataFields {
                    title: Some("KryptonDelta".to_string()),
                    summary: Some("visible delta summary".to_string()),
                    series: Some("series-delta".to_string()),
                    tags: vec!["shared".to_string()],
                    ..MetadataFields::default()
                },
                "/other/d",
            ),
            ImportManifestItem {
                source: "notes/guide.md".to_string(),
                files: None,
                metadata: Some(MetadataFields {
                    title: Some("KryptonGuide".to_string()),
                    summary: Some("visible guide summary".to_string()),
                    series: Some("series-doc".to_string()),
                    tags: vec!["doc".to_string(), "shared".to_string()],
                    ..MetadataFields::default()
                }),
                placement: Some(Placement {
                    path: "/other/doc".to_string(),
                }),
                frame_structure: None,
            },
        ],
    };
    let assets = import_manifest(&mut admin, &root_id, manifest);
    assert_eq!(assets.len(), 5);
    let a = assets[0].clone();
    let b = assets[1].clone();
    let doc = assets[4].clone();
    wait_index_ready(&workspace.library, 5);

    // Fresh index: batched content doc/units, profiles and derived features
    // match the indexed documents, and batched preview states are Ready for
    // frame assets (the non-frame document has no preview output).
    let all = admin
        .assets_search(&SearchParams {
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("initial search");
    assert_eq!(all.items.len(), 5);
    assert_eq!(all.retrieval.coverage.total_active, 5);
    assert_eq!(all.retrieval.coverage.lexical_indexed, 5);
    for item in &all.items {
        assert!(!item.processing.derived_paused);
        if item.asset_id == doc {
            assert_eq!(item.processing.previews, ProcessingState::Missing);
        } else {
            assert_eq!(item.processing.previews, ProcessingState::Ready);
        }
    }
    let by_content = admin
        .assets_search(&SearchParams {
            query: Some("zephyrquartz".to_string()),
            ..SearchParams::default()
        })
        .expect("content search");
    assert_eq!(by_content.items.len(), 1);
    assert_eq!(by_content.items[0].asset_id, doc);
    assert!(
        by_content.items[0]
            .content_locations
            .as_ref()
            .is_some_and(|locations| !locations.is_empty())
    );

    // Collections and rights feed facets and search through batched loaders.
    let created = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: "c1".to_string(),
                        description: None,
                    },
                    CollectionOperation::Create {
                        name: "c2".to_string(),
                        description: None,
                    },
                ],
            },
            None,
        )
        .expect("create collections");
    let c1 = created.operations[0].collection_id.clone().unwrap();
    let c2 = created.operations[1].collection_id.clone().unwrap();
    admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::AddMembers {
                        collection_id: c1.clone(),
                        asset_ids: vec![a.clone(), b.clone()],
                    },
                    CollectionOperation::AddMembers {
                        collection_id: c2.clone(),
                        asset_ids: vec![a.clone()],
                    },
                ],
            },
            None,
        )
        .expect("add members");
    let mut updates = BTreeMap::new();
    for (name, value) in [
        ("license_scope", "owned"),
        ("valid_until", "2099-01-01T00:00:00Z"),
        ("review_status", "accepted"),
        ("responsible_party", "alpha-owner"),
    ] {
        updates.insert(
            name.to_string(),
            RightsFieldUpdate {
                known: true,
                value: Some(value.to_string()),
            },
        );
    }
    admin
        .admin_rights_revise(
            &AdminRightsReviseParams {
                asset_id: a.clone(),
                expected_revision: 1,
                updates,
                reason: Some("batch test".to_string()),
            },
            Some("batch-rights"),
        )
        .expect("revise rights");

    let admin_facets = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(
                [
                    "asset_class",
                    "mime",
                    "format_id",
                    "format_subtype",
                    "model_family",
                    "frame_structure_mode",
                    "slot_count",
                    "playback_frame_count",
                    "fps",
                    "loop",
                    "tags",
                    "series",
                    "collection",
                    "completeness",
                    "rights_status",
                    "rights_review_status",
                    "rights_license_scope",
                    "rights_responsible_party",
                ]
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            ),
        })
        .expect("admin facets");
    assert!(admin_facets.index_generation >= 1);
    let class_values = value_map(field(&admin_facets, "asset_class"));
    assert_eq!(class_values.get("frame_sequence"), Some(&3));
    assert_eq!(class_values.get("static_image"), Some(&1));
    assert_eq!(class_values.get("document"), Some(&1));
    let mime_values = value_map(field(&admin_facets, "mime"));
    assert_eq!(mime_values.get("image/png"), Some(&4));
    assert_eq!(mime_values.get("text/markdown"), Some(&1));
    let format_values = value_map(field(&admin_facets, "format_id"));
    assert_eq!(format_values.get("png"), Some(&4));
    assert_eq!(format_values.get("markdown"), Some(&1));
    assert_eq!(field(&admin_facets, "format_id").unknown_count, 0);
    let subtype_values = value_map(field(&admin_facets, "format_subtype"));
    assert_eq!(subtype_values.get("grid"), Some(&3));
    assert_eq!(subtype_values.get("single"), Some(&1));
    assert_eq!(subtype_values.get("markdown"), Some(&1));
    assert_eq!(field(&admin_facets, "format_subtype").unknown_count, 0);
    assert!(field(&admin_facets, "model_family").values.is_empty());
    assert_eq!(field(&admin_facets, "model_family").unknown_count, 5);
    let mode_values = value_map(field(&admin_facets, "frame_structure_mode"));
    assert_eq!(mode_values.get("grid"), Some(&3));
    assert_eq!(mode_values.get("single"), Some(&1));
    assert_eq!(mode_values.get("none"), Some(&1));
    let tag_values = value_map(field(&admin_facets, "tags"));
    assert_eq!(tag_values.get("shared"), Some(&5));
    assert_eq!(tag_values.get("alpha"), Some(&1));
    assert_eq!(tag_values.get("beta"), Some(&1));
    assert_eq!(tag_values.get("gamma"), Some(&1));
    assert_eq!(tag_values.get("doc"), Some(&1));
    let series_values = value_map(field(&admin_facets, "series"));
    for name in [
        "series-alpha",
        "series-beta",
        "series-gamma",
        "series-delta",
        "series-doc",
    ] {
        assert_eq!(series_values.get(name), Some(&1), "series {name}");
    }
    let collection_values = value_map(field(&admin_facets, "collection"));
    assert_eq!(collection_values.get(&c1), Some(&2));
    assert_eq!(collection_values.get(&c2), Some(&1));
    assert_eq!(field(&admin_facets, "collection").unknown_count, 3);
    assert!(!field(&admin_facets, "completeness").values.is_empty());
    let status_values = value_map(field(&admin_facets, "rights_status"));
    assert_eq!(status_values.get("valid"), Some(&1));
    assert_eq!(field(&admin_facets, "rights_status").unknown_count, 4);
    let review_values = value_map(field(&admin_facets, "rights_review_status"));
    assert_eq!(review_values.get("accepted"), Some(&1));
    assert_eq!(
        field(&admin_facets, "rights_review_status").unknown_count,
        4
    );
    let license_values = value_map(field(&admin_facets, "rights_license_scope"));
    assert_eq!(license_values.get("owned"), Some(&1));
    assert_eq!(
        field(&admin_facets, "rights_license_scope").unknown_count,
        4
    );
    let party_values = value_map(field(&admin_facets, "rights_responsible_party"));
    assert_eq!(party_values.get("alpha-owner"), Some(&1));
    assert_eq!(
        field(&admin_facets, "rights_responsible_party").unknown_count,
        4
    );

    let filtered_facets = admin
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                series: Some("series-beta".to_string()),
                ..SearchFilters::default()
            }),
            fields: Some(vec!["asset_class".to_string(), "tags".to_string()]),
        })
        .expect("filtered facets");
    assert_eq!(
        value_map(field(&filtered_facets, "asset_class")).get("frame_sequence"),
        Some(&1)
    );
    assert_eq!(
        value_map(field(&filtered_facets, "tags")).get("shared"),
        Some(&1)
    );

    // Batched preview states while derived processing is paused: ready previews
    // stay Ready, missing ones become Pending, then return to Missing.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused = admin
        .assets_search(&SearchParams {
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("paused search");
    for item in &paused.items {
        assert!(item.processing.derived_paused);
        if item.asset_id == doc {
            assert_eq!(item.processing.previews, ProcessingState::Pending);
        } else {
            assert_eq!(item.processing.previews, ProcessingState::Ready);
        }
    }
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let resumed = admin
        .assets_search(&SearchParams {
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("resumed search");
    for item in &resumed.items {
        assert!(!item.processing.derived_paused);
        if item.asset_id == doc {
            assert_eq!(item.processing.previews, ProcessingState::Missing);
        } else {
            assert_eq!(item.processing.previews, ProcessingState::Ready);
        }
    }

    // Restricted principal: hidden assets are removed, hidden metadata fields
    // stay hidden in search and facets, and unreadable filters/facets fail with
    // out_of_scope.
    let issued = issue_session(&mut admin, "batch-alice", CapabilityTier::ReadOnly);
    let mut alice =
        ApiClient::connect_data(&workspace.runtime, &issued.token).expect("alice data client");
    admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "batch-alice".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![a.clone(), b.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec![
                    "summary".to_string(),
                    "tags".to_string(),
                    "collections".to_string(),
                    "license_scope".to_string(),
                    "ocr".to_string(),
                ]),
                collection_scope: AccessCollectionScope::Ids,
                collection_ids: Some(vec![c1.clone()]),
            },
            None,
        )
        .expect("allow alice");

    let alice_search = alice
        .assets_search(&SearchParams {
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("alice search");
    assert_eq!(alice_search.items.len(), 2);
    assert_eq!(alice_search.retrieval.coverage.total_active, 2);
    assert!(
        alice_search
            .items
            .iter()
            .all(|item| item.asset_id == a || item.asset_id == b)
    );
    for item in &alice_search.items {
        assert_eq!(item.title, None);
        assert!(item.summary.is_some());
    }
    let hidden_title = alice
        .assets_search(&SearchParams {
            query: Some("KryptonBeta".to_string()),
            ..SearchParams::default()
        })
        .expect("hidden title search");
    assert!(hidden_title.items.is_empty());
    let visible_summary = alice
        .assets_search(&SearchParams {
            query: Some("betaword".to_string()),
            ..SearchParams::default()
        })
        .expect("visible summary search");
    assert_eq!(visible_summary.items.len(), 1);
    assert_eq!(visible_summary.items[0].asset_id, b);
    assert_eq!(visible_summary.items[0].title, None);
    let hidden_doc = alice
        .assets_search(&SearchParams {
            query: Some("zephyrquartz".to_string()),
            ..SearchParams::default()
        })
        .expect("hidden doc search");
    assert!(hidden_doc.items.is_empty());

    let hidden_missing = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            missing_fields: Some(vec!["title".to_string()]),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_missing.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_missing.details.get("reason").and_then(Value::as_str),
        Some("field_out_of_scope")
    );
    let hidden_series = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            series: Some("series-alpha".to_string()),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_series.code, ErrorCode::OutOfScope);
    let hidden_collection = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            collection_ids: Some(vec![c2.clone()]),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_collection.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_collection
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("collection_out_of_scope")
    );

    let alice_facets = alice
        .facets_list(&FacetsListParams::default())
        .expect("alice default facets");
    let alice_classes = value_map(field(&alice_facets, "asset_class"));
    assert_eq!(alice_classes.get("frame_sequence"), Some(&2));
    assert!(!alice_classes.contains_key("static_image"));
    assert!(!alice_classes.contains_key("document"));
    assert_eq!(
        value_map(field(&alice_facets, "mime")).get("image/png"),
        Some(&2)
    );
    let alice_tags = value_map(field(&alice_facets, "tags"));
    assert_eq!(alice_tags.get("shared"), Some(&2));
    assert_eq!(alice_tags.get("alpha"), Some(&1));
    assert_eq!(alice_tags.get("beta"), Some(&1));
    assert!(!alice_tags.contains_key("gamma"));
    let alice_series = field(&alice_facets, "series");
    assert!(alice_series.values.is_empty());
    assert_eq!(alice_series.unknown_count, 0);
    let alice_collections = value_map(field(&alice_facets, "collection"));
    assert_eq!(alice_collections.get(&c1), Some(&2));
    assert!(!alice_collections.contains_key(&c2));
    assert_eq!(field(&alice_facets, "collection").unknown_count, 0);

    let alice_explicit = alice
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["rights_license_scope".to_string()]),
        })
        .expect("alice explicit rights facets");
    let alice_license = value_map(field(&alice_explicit, "rights_license_scope"));
    assert_eq!(alice_license.get("owned"), Some(&1));
    assert_eq!(
        field(&alice_explicit, "rights_license_scope").unknown_count,
        1
    );
    let hidden_review_status = expect_api_error(alice.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["rights_review_status".to_string()]),
    }));
    assert_eq!(hidden_review_status.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_review_status
            .details
            .get("field")
            .and_then(Value::as_str),
        Some("review_status")
    );

    let hidden_rights_status = expect_api_error(alice.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["rights_status".to_string()]),
    }));
    assert_eq!(hidden_rights_status.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_rights_status
            .details
            .get("field")
            .and_then(Value::as_str),
        Some("valid_until")
    );
    let hidden_series_facet = expect_api_error(alice.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["series".to_string()]),
    }));
    assert_eq!(hidden_series_facet.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_series_facet
            .details
            .get("field")
            .and_then(Value::as_str),
        Some("series")
    );
    let alice_filtered_facets = alice
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                tags: Some(vec!["shared".to_string()]),
                ..SearchFilters::default()
            }),
            fields: Some(vec!["asset_class".to_string()]),
        })
        .expect("alice filtered facets");
    assert_eq!(
        value_map(field(&alice_filtered_facets, "asset_class")).get("frame_sequence"),
        Some(&2)
    );

    // Sanity: an unfiltered admin search still sees all five assets after
    // the restricted principal's requests.
    let final_admin = admin
        .assets_search(&SearchParams {
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("final admin search");
    assert_eq!(final_admin.items.len(), 5);

    proc.stop();
}
