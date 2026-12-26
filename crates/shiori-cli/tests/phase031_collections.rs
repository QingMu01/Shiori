use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

fn shiori_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori"))
}

fn core_bin() -> PathBuf {
    let shiori = shiori_bin();
    let parent = shiori.parent().expect("shiori binary parent");
    let candidate = parent.join(if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    });
    assert!(
        candidate.is_file(),
        "shiori-core binary not found at {}; run cargo test --workspace",
        candidate.display()
    );
    candidate
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    command.output().expect("run shiori")
}

fn run_json(runtime: &Path, args: &[&str]) -> Value {
    let output = run_shiori(runtime, args);
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn stdout_text(output: &Output) -> String {
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn collection_commands_echo_name_for_create_and_rename() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let started = run_json(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(started["started"], json!(true));

    // JSON create exposes the trimmed stored name alongside the new ID.
    let created = run_json(
        &runtime,
        &["collection", "create", "--name", " 集合甲 ", "--json"],
    );
    let collection_id = created["operations"][0]["collection_id"]
        .as_str()
        .expect("collection id")
        .to_string();
    assert_eq!(created["operations"][0]["name"], json!("集合甲"));

    // Duplicate-name failure omits name but reports current.name in the error.
    let duplicate = run_json(
        &runtime,
        &["collection", "create", "--name", "集合甲", "--json"],
    );
    assert_eq!(duplicate["operations"][0]["ok"], json!(false));
    assert!(duplicate["operations"][0].get("name").is_none());
    assert_eq!(
        duplicate["operations"][0]["error"]["details"]["current"]["name"],
        json!("集合甲")
    );

    // Human output shows the name in the success detail.
    let created_text = stdout_text(&run_shiori(
        &runtime,
        &["collection", "create", "--name", "集合乙"],
    ));
    assert!(created_text.contains("name=集合乙"), "{created_text}");
    let second_id = run_json(&runtime, &["collection", "list", "--json"]);
    let second_id = second_id["collections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|collection| collection["name"] == json!("集合乙"))
        .expect("second collection")["collection_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Rename echoes the new name in both JSON and human output.
    let renamed = run_json(
        &runtime,
        &[
            "collection",
            "rename",
            "--collection-id",
            &second_id,
            "--name",
            "集合丙",
            "--json",
        ],
    );
    assert_eq!(renamed["operations"][0]["name"], json!("集合丙"));
    let renamed_text = stdout_text(&run_shiori(
        &runtime,
        &[
            "collection",
            "rename",
            "--collection-id",
            &second_id,
            "--description",
            "仅更新描述",
        ],
    ));
    assert!(renamed_text.contains("name=集合丙"), "{renamed_text}");

    // Delete omits name in JSON and human output.
    let deleted = run_json(
        &runtime,
        &[
            "collection",
            "delete",
            "--collection-id",
            &collection_id,
            "--json",
        ],
    );
    assert_eq!(deleted["operations"][0]["status"], json!("applied"));
    assert!(deleted["operations"][0].get("name").is_none());
    let deleted_text = stdout_text(&run_shiori(
        &runtime,
        &["collection", "delete", "--collection-id", &second_id],
    ));
    assert!(!deleted_text.contains("name="), "{deleted_text}");
}
