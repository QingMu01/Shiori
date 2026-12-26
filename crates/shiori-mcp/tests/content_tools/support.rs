use super::*;

pub(crate) fn tool_ok(response: &Value) -> &Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected JSON-RPC success, got: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(false),
        "tool returned error: {result}"
    );
    result
}

pub(crate) fn assert_tool_error(response: &Value, code: ErrorCode) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected tool error result, got JSON-RPC error: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(true),
        "expected tool error: {result}"
    );
    assert_eq!(result["content"][0]["type"], json!("text"));
    let error = result["structuredContent"]["error"].clone();
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    assert!(error["retryable"].is_boolean());
    assert!(error["details"].is_object());
    let expected_text = format!(
        "{}: {}",
        error["code"].as_str().unwrap_or(""),
        error["message"].as_str().unwrap_or("")
    );
    assert_eq!(result["content"][0]["text"], json!(expected_text));
    error
}

pub(crate) fn upload_chunked(admin: &mut ApiClient, upload_id: &str, path: &str, bytes: &[u8]) {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: upload_id.to_string(),
                path: path.to_string(),
                offset: 0,
                data_base64: encoded,
            },
            None,
        )
        .expect("upload put");
}

pub(crate) fn create_sealed_upload(
    admin: &mut ApiClient,
    session_id: &str,
    target_placement: Option<&str>,
    files: &[(&str, &[u8])],
) -> String {
    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session_id.to_string()),
                target_placement: target_placement.map(|path| Placement {
                    path: path.to_string(),
                }),
                ttl_seconds: None,
            },
            None,
        )
        .expect("create upload");
    for (path, bytes) in files {
        upload_chunked(admin, &upload.upload_id, path, bytes);
    }
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal upload");
    upload.upload_id
}

pub(crate) fn assert_upload_consumed_or_purged(admin: &mut ApiClient, upload_id: &str) {
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list uploads");
    // Maintenance purges consumed sessions once the consuming job is terminal,
    // so the row can legitimately disappear before this check.
    if let Some(entry) = listed
        .sessions
        .iter()
        .find(|entry| entry.upload_id == upload_id)
    {
        assert_eq!(entry.status, UploadSessionStatus::Consumed);
    }
}

pub(crate) fn get_asset(admin: &mut ApiClient, asset_id: &str) -> shiori_api::AssetView {
    let mut result = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get");
    result.items.remove(0).asset.expect("asset")
}

pub(crate) const CONTENT_TOOL_NAMES: [&str; 6] = [
    "import_assets",
    "replace_asset_content",
    "set_frame_structure",
    "move_assets",
    "delete_assets",
    "restore_assets",
];
