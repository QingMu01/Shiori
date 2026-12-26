use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_testkit::process::CoreServer;
use tempfile::TempDir;

use shiori_testkit::wait::wait_job_terminal as wait_job;
fn start_core(library: &Path, runtime: &Path, log: &Path) -> (CoreServer, ApiClient) {
    CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        &[],
    )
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
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        samples_root,
    }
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

fn issue_session(admin: &mut ApiClient, runtime: &Path) -> ApiClient {
    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "ai-collection-name".to_string(),
                display_name: Some("ai-collection-name-display".to_string()),
            },
            adapter: "mcp".to_string(),
            client_name: Some("ai-collection-name-client".to_string()),
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    ApiClient::connect_data(runtime, &issued.token).expect("data client")
}

fn single_structure() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    }
}

fn import_static(admin: &mut ApiClient, root_id: &str, source: &str) -> String {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                manifest: ImportManifest {
                    items: vec![ImportManifestItem {
                        source: source.to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some("集合名称资产".to_string()),
                            ..MetadataFields::default()
                        }),
                        frame_structure: Some(single_structure()),
                        placement: None,
                    }],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    assert_eq!(
        plan.failure_count, 0,
        "import plan failures: {:?}",
        plan.items
    );
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "import job: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    result.items[0].asset_id.clone().expect("asset id")
}

fn update(
    client: &mut ApiClient,
    dry_run: bool,
    operations: Vec<CollectionOperation>,
    idempotency_key: Option<&str>,
) -> CollectionsUpdateResult {
    client
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: dry_run.then_some(true),
                atomic: None,
                operations,
            },
            idempotency_key,
        )
        .expect("collections.update")
}

fn list_collections(admin: &mut ApiClient) -> Vec<CollectionView> {
    admin
        .collections_list(&CollectionsListParams::default())
        .expect("collections.list")
        .collections
}

fn result_json(operation: &CollectionOperationResult) -> Value {
    serde_json::to_value(operation).expect("serialize operation result")
}

#[test]
fn collection_operation_results_include_name_on_create_and_rename() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut ai = issue_session(&mut admin, &workspace.runtime);
    let asset_id = import_static(&mut admin, &root_id, SampleCode::D.relative_path());

    // Dry-run create returns the normalized name without allocating an ID.
    let dry_create = update(
        &mut ai,
        true,
        vec![CollectionOperation::Create {
            name: " 特效 ".to_string(),
            description: Some("测试集合".to_string()),
        }],
        None,
    );
    let operation = &dry_create.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::WouldApply);
    assert!(operation.collection_id.is_none());
    assert!(operation.revision.is_none());
    assert_eq!(operation.name.as_deref(), Some("特效"));
    assert_eq!(result_json(operation)["name"], json!("特效"));
    assert!(list_collections(&mut admin).is_empty());

    // Real create returns the stored name so callers know ID and name together.
    let created = update(
        &mut ai,
        false,
        vec![CollectionOperation::Create {
            name: " 特效 ".to_string(),
            description: Some("测试集合".to_string()),
        }],
        Some("create-name"),
    );
    let operation = &created.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Applied);
    let collection_id = operation.collection_id.clone().expect("collection id");
    assert_eq!(operation.revision, Some(1));
    assert_eq!(operation.name.as_deref(), Some("特效"));
    assert_eq!(result_json(operation)["name"], json!("特效"));
    let listed = list_collections(&mut admin);
    assert_eq!(listed.len(), 1, "empty collection must be listed");
    assert_eq!(listed[0].collection_id, collection_id);
    assert_eq!(listed[0].name, "特效");
    assert_eq!(listed[0].member_count, 0);

    // Replaying the idempotent create keeps the name too.
    let replay = update(
        &mut ai,
        false,
        vec![CollectionOperation::Create {
            name: " 特效 ".to_string(),
            description: Some("测试集合".to_string()),
        }],
        Some("create-name"),
    );
    assert_eq!(
        replay.operations[0].collection_id,
        Some(collection_id.clone())
    );
    assert_eq!(replay.operations[0].name.as_deref(), Some("特效"));

    // Failed operations do not carry a name; the conflict error still reports current.name.
    let duplicate = update(
        &mut ai,
        false,
        vec![CollectionOperation::Create {
            name: "特效".to_string(),
            description: None,
        }],
        None,
    );
    let operation = &duplicate.operations[0];
    assert!(!operation.ok);
    assert!(operation.name.is_none());
    assert!(result_json(operation).get("name").is_none());
    let error = operation.error.as_ref().expect("conflict error");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("collection_name_exists"));
    assert_eq!(error.details["current"]["name"], json!("特效"));

    // Dry-run rename reports the target name while leaving stored data untouched.
    let dry_rename = update(
        &mut ai,
        true,
        vec![CollectionOperation::Rename {
            collection_id: collection_id.clone(),
            expected_revision: None,
            name: Some("新特效".to_string()),
            description: None,
        }],
        None,
    );
    let operation = &dry_rename.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::WouldApply);
    assert_eq!(operation.name.as_deref(), Some("新特效"));
    assert_eq!(list_collections(&mut admin)[0].name, "特效");

    // Real rename returns the new name.
    let renamed = update(
        &mut ai,
        false,
        vec![CollectionOperation::Rename {
            collection_id: collection_id.clone(),
            expected_revision: Some(1),
            name: Some("新特效".to_string()),
            description: None,
        }],
        None,
    );
    let operation = &renamed.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Applied);
    assert_eq!(operation.revision, Some(2));
    assert_eq!(operation.name.as_deref(), Some("新特效"));
    assert_eq!(result_json(operation)["name"], json!("新特效"));
    assert_eq!(list_collections(&mut admin)[0].name, "新特效");

    // Unchanged rename (dry-run and real) reports the current name.
    let dry_unchanged = update(
        &mut ai,
        true,
        vec![CollectionOperation::Rename {
            collection_id: collection_id.clone(),
            expected_revision: None,
            name: Some("新特效".to_string()),
            description: None,
        }],
        None,
    );
    assert_eq!(
        dry_unchanged.operations[0].status,
        CollectionOperationStatus::WouldUnchanged
    );
    assert_eq!(dry_unchanged.operations[0].name.as_deref(), Some("新特效"));
    let unchanged = update(
        &mut ai,
        false,
        vec![CollectionOperation::Rename {
            collection_id: collection_id.clone(),
            expected_revision: None,
            name: Some("新特效".to_string()),
            description: None,
        }],
        None,
    );
    assert_eq!(
        unchanged.operations[0].status,
        CollectionOperationStatus::Unchanged
    );
    assert_eq!(unchanged.operations[0].revision, Some(2));
    assert_eq!(unchanged.operations[0].name.as_deref(), Some("新特效"));

    // Description-only rename reports the unchanged current name.
    let described = update(
        &mut ai,
        false,
        vec![CollectionOperation::Rename {
            collection_id: collection_id.clone(),
            expected_revision: None,
            name: None,
            description: Some("新描述".to_string()),
        }],
        None,
    );
    let operation = &described.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Applied);
    assert_eq!(operation.revision, Some(3));
    assert_eq!(operation.name.as_deref(), Some("新特效"));

    // Membership and delete operations omit name entirely.
    let added = update(
        &mut ai,
        false,
        vec![CollectionOperation::AddMembers {
            collection_id: collection_id.clone(),
            asset_ids: vec![asset_id.clone()],
        }],
        None,
    );
    let operation = &added.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Applied);
    assert!(operation.name.is_none());
    assert!(result_json(operation).get("name").is_none());

    let removed = update(
        &mut ai,
        false,
        vec![CollectionOperation::RemoveMembers {
            collection_id: collection_id.clone(),
            asset_ids: vec![asset_id],
        }],
        None,
    );
    let operation = &removed.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Applied);
    assert!(operation.name.is_none());
    assert!(result_json(operation).get("name").is_none());

    let missing_asset = "018f4c2a-0000-7000-8000-000000000099";
    let failed_members = update(
        &mut ai,
        false,
        vec![CollectionOperation::AddMembers {
            collection_id: collection_id.clone(),
            asset_ids: vec![missing_asset.to_string()],
        }],
        None,
    );
    let operation = &failed_members.operations[0];
    assert!(!operation.ok);
    assert!(operation.name.is_none());
    assert!(result_json(operation).get("name").is_none());

    let deleted = update(
        &mut ai,
        false,
        vec![CollectionOperation::Delete {
            collection_id,
            expected_revision: None,
        }],
        None,
    );
    let operation = &deleted.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Applied);
    assert!(operation.name.is_none());
    assert!(result_json(operation).get("name").is_none());
    assert!(list_collections(&mut admin).is_empty());

    proc.stop();
}
