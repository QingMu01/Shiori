use super::*;

pub(crate) use crate::common::decode_base64 as png_bytes;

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

pub(crate) fn tool_err(response: &Value) -> &Value {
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
    // Error text matches `code: message` from structuredContent.error.
    let error = &result["structuredContent"]["error"];
    let expected_text = format!(
        "{}: {}",
        error["code"].as_str().unwrap_or(""),
        error["message"].as_str().unwrap_or("")
    );
    assert_eq!(result["content"][0]["text"], json!(expected_text));
    result
}

pub(crate) fn assert_tool_error(response: &Value, code: ErrorCode) -> Value {
    let result = tool_err(response);
    let error = result["structuredContent"]["error"].clone();
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    assert!(error["retryable"].is_boolean());
    assert!(error["details"].is_object());
    error
}

pub(crate) fn search_filter_schema_properties(schema: &Value) -> Vec<&str> {
    schema["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .map(String::as_str)
        .collect()
}

pub(crate) fn struct_image_sha(structured: &Value, content: &[Value]) -> Value {
    let image = content
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    let bytes = png_bytes(image["data"].as_str().unwrap());
    assert_eq!(
        structured["byte_length"].as_u64().unwrap() as usize,
        bytes.len()
    );
    assert_eq!(
        structured["image_sha256"].as_str().unwrap(),
        common::sha256_hex(&bytes)
    );
    json!(true)
}

pub(crate) fn preview_id_read_succeeds(admin: &mut ApiClient, preview_id: &str) -> bool {
    let read: PreviewReadResult = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.to_string(),
            max_size: None,
        })
        .expect("read preview");
    let _ = read.mime;
    true
}
