use super::support::*;
use super::*;

#[test]
fn import_root_rejects_ancestors_and_startup_rejects_overlapping_runtime() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let parent = fs::canonicalize(library.parent().unwrap()).unwrap();
    let ancestor = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: parent.to_string_lossy().into_owned(),
            label: Some("parent".to_string()),
        },
        None,
    ));
    assert_eq!(ancestor.code, ErrorCode::InvalidRequest);
    assert_eq!(
        ancestor.details.get("field").and_then(Value::as_str),
        Some("path")
    );
    assert_eq!(
        ancestor.details.get("reason").and_then(Value::as_str),
        Some("path_not_allowed")
    );

    // Legal sibling and nested subdirectories still work.
    let nested = samples_root.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let added_sibling = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            Some("samples-root-key"),
        )
        .expect("sibling root");
    let added_nested = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: nested.to_string_lossy().into_owned(),
                label: Some("nested".to_string()),
            },
            None,
        )
        .expect("nested root");
    assert_ne!(added_sibling.root.root_id, added_nested.root.root_id);

    // Same key/params replay works even after the directory is removed.
    let replay_root = prepare_replay_root(parent.as_path());
    let replay_key = "replay-root-key";
    let added = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: replay_root.to_string_lossy().into_owned(),
                label: Some("replay".to_string()),
            },
            Some(replay_key),
        )
        .expect("add replay root");
    fs::remove_dir_all(&replay_root).unwrap();
    let replayed = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: replay_root.to_string_lossy().into_owned(),
                label: Some("replay".to_string()),
            },
            Some(replay_key),
        )
        .expect("replay deleted root");
    assert_eq!(replayed, added);
    let different = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: replay_root.to_string_lossy().into_owned(),
            label: Some("other".to_string()),
        },
        Some(replay_key),
    ));
    assert_eq!(different.code, ErrorCode::Conflict);
    assert_eq!(
        different.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );

    #[cfg(unix)]
    {
        let link = samples_root.join("link_to_library.bin");
        std::os::unix::fs::symlink(library.join("catalog.db"), &link).unwrap();
        let plan = admin
            .call_value(
                "assets.import.plan",
                json!({
                    "root_id": added_sibling.root.root_id,
                    "manifest": {
                        "items": [{
                            "source": "link_to_library.bin",
                            "frame_structure": {"mode": "single"}
                        }]
                    }
                }),
                None,
            )
            .expect("plan symlink source");
        assert_eq!(plan["items"][0]["ok"], json!(false));
        assert_eq!(plan["items"][0]["error"]["code"], json!("out_of_scope"));
        assert_eq!(
            plan["items"][0]["error"]["details"]["reason"],
            json!("source_outside_root")
        );
        fs::remove_file(link).unwrap();
    }
    stop_core(proc);

    // Runtime inside the library directory must fail startup before writing.
    let tmp2 = tempfile::tempdir().expect("tempdir");
    let library2 = tmp2.path().join("library");
    let runtime2 = library2.join("runtime");
    let log2 = tmp2.path().join("core.log");
    let mut proc2 = spawn_core(&library2, &runtime2, &log2, &[]);
    let status = proc2
        .wait_exit(Duration::from_secs(5))
        .expect("overlapping runtime must fail");
    assert!(!status.success());
    assert!(!library2.exists());
    assert!(!runtime2.exists());
    let log_text = fs::read_to_string(&log2).unwrap_or_default();
    assert!(
        log_text.contains("must not overlap"),
        "expected overlap error, got: {log_text}"
    );
}
