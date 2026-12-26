//! `read_content` and `export_assets`: raw bytes / package export of asset
//! content.

use serde_json::{Value, json};
use shiori_api::{ContentReadResult, ExportSubmitResult};

use super::text::{arguments_object, file_role_str};
use super::{ToolOutput, image_block, resource_link, text_block};
use crate::core_client::{CoreConfig, CoreError, parse_result};

fn decode_base64_standard(input: &str) -> Option<Vec<u8>> {
    let mut filtered: Vec<u8> = input
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if !filtered.len().is_multiple_of(4) {
        return None;
    }
    let decode_char = |byte: u8| -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut output = Vec::with_capacity(filtered.len() / 4 * 3);
    let chunks = filtered.len() / 4;
    for chunk_index in 0..chunks {
        let start = chunk_index * 4;
        let padding = filtered[start..start + 4]
            .iter()
            .filter(|byte| **byte == b'=')
            .count();
        if padding > 2 {
            return None;
        }
        if padding > 0 && chunk_index + 1 != chunks {
            return None;
        }
        let a = decode_char(filtered[start])?;
        let b = decode_char(filtered[start + 1])?;
        let c = if filtered[start + 2] == b'=' {
            0
        } else {
            decode_char(filtered[start + 2])?
        };
        let d = if filtered[start + 3] == b'=' {
            0
        } else {
            decode_char(filtered[start + 3])?
        };
        output.push((a << 2) | (b >> 4));
        if padding < 2 {
            output.push((b << 4) | (c >> 2));
        }
        if padding == 0 {
            output.push((c << 6) | d);
        }
    }
    filtered.clear();
    Some(output)
}

pub(super) fn read_content(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("content.read", arguments.clone())?;
    let result: ContentReadResult = parse_result(raw)?;
    let role = file_role_str(result.file_role);
    let resource_uri = if result.ordinal == 0 {
        format!(
            "shiori://content/{}/{}/{}",
            result.asset_id, result.version_id, role
        )
    } else {
        format!(
            "shiori://content/{}/{}/{}/{}",
            result.asset_id, result.version_id, role, result.ordinal
        )
    };
    let full_file =
        result.offset == 0 && result.bytes_returned == result.total_size && !result.truncated;
    let inline_image = full_file && result.mime.starts_with("image/");
    let inline_text = if full_file && result.mime.starts_with("text/") {
        decode_base64_standard(&result.data_base64).and_then(|bytes| String::from_utf8(bytes).ok())
    } else {
        None
    };
    let inlined = inline_image || inline_text.is_some();
    let mut text = format!(
        "name: {}\nmime: {}\nsha256: {}\ntotal_size: {} bytes\nrange: offset={} bytes_returned={} truncated={}",
        result.name,
        result.mime,
        result.sha256,
        result.total_size,
        result.offset,
        result.bytes_returned,
        result.truncated
    );
    if !full_file {
        text.push_str(
            "\nthis response contains a byte range, not the complete file; bytes for this range are in structuredContent.data_base64",
        );
        if result.truncated {
            let next_offset = result.offset + result.bytes_returned;
            text.push_str(&format!(
                "; continue with offset={next_offset} and max_bytes (at most 16777216)"
            ));
        }
    } else if !inlined {
        text.push_str(
            "\nfile bytes are not inlined in content; they are in structuredContent.data_base64",
        );
    }
    let mut content = vec![text_block(text)];
    if inline_image {
        content.push(image_block(result.data_base64.clone(), result.mime.clone()));
    } else if let Some(text_content) = inline_text {
        content.push(text_block(text_content));
    }
    content.push(resource_link(
        resource_uri.clone(),
        result.name.clone(),
        result.mime.clone(),
    ));
    let mut structured = json!({
        "asset_id": result.asset_id,
        "version_id": result.version_id,
        "file_role": role,
        "ordinal": result.ordinal,
        "name": result.name,
        "mime": result.mime,
        "sha256": result.sha256,
        "total_size": result.total_size,
        "offset": result.offset,
        "bytes_returned": result.bytes_returned,
        "truncated": result.truncated,
        "encoding": "base64",
        "resource_uri": resource_uri,
    });
    if !inlined {
        structured["data_base64"] = json!(result.data_base64);
    }
    Ok(ToolOutput {
        content,
        structured,
    })
}

pub(super) fn export_assets(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw =
        config.call_value_with_key("assets.export", Value::Object(params), idempotency_key)?;
    let result: ExportSubmitResult = parse_result(raw.clone())?;
    let output_count: u32 = result.items.iter().map(|item| item.output_count).sum();
    let timed_mode = arguments
        .get("spec")
        .and_then(|spec| spec.get("mode"))
        .and_then(Value::as_str)
        == Some("timed_frames");
    let mode_text = if timed_mode {
        format!(" mode=timed_frames timed_frames={output_count}")
    } else {
        String::new()
    };
    let text = format!(
        "phase=queued job_id={} delivery_id={} target_path={} processor={}@{} items={} output_count={}{mode_text}\nartifacts are not published yet; use get_job to query progress, delivery status and per-item results",
        result.job_id,
        result.delivery_id,
        result.target_path,
        result.processor.id,
        result.processor.version,
        result.items.len(),
        output_count
    );
    Ok(ToolOutput {
        content: vec![text_block(text)],
        structured: raw,
    })
}
