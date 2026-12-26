use std::path::Path;
use std::process::Output;

use serde_json::{Value, json};
use shiori_testkit::assert::parse_json_output as parse_json;
use shiori_testkit::cli::{CliRunner, for_shiori_bin};

fn cli_runner() -> CliRunner {
    for_shiori_bin(shiori_testkit::shiori_cli_bin!())
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    let runtime = runtime.to_string_lossy();
    let mut full: Vec<&str> = vec!["--runtime-dir", runtime.as_ref()];
    full.extend_from_slice(args);
    cli_runner().run(&full)
}

fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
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
