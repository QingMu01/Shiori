//! Canonical JSON bytes for deterministic manifests and digests
//! (contract §9.4): UTF-8, object keys sorted by UTF-8 bytes, no whitespace,
//! no trailing newline, shortest round-trip finite decimals, integers without
//! a fractional part.

use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};

use crate::process::auth::sha256_hex;

pub fn canonical_json_bytes(value: &Value) -> Result<Vec<u8>, ApiError> {
    let mut output = String::new();
    write_value(value, &mut output)?;
    Ok(output.into_bytes())
}

pub fn canonical_json_string(value: &Value) -> Result<String, ApiError> {
    let bytes = canonical_json_bytes(value)?;
    String::from_utf8(bytes)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "canonical JSON produced invalid UTF-8"))
}

pub fn canonical_json_sha256(value: &Value) -> Result<String, ApiError> {
    let bytes = canonical_json_bytes(value)?;
    Ok(sha256_hex(bytes))
}

fn write_value(value: &Value, out: &mut String) -> Result<(), ApiError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => write_number(number, out)?,
        Value::String(text) => {
            let escaped = serde_json::to_string(text)
                .map_err(|error| crate::storage::db::internal_error("canonical string", error))?;
            out.push_str(&escaped);
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                let escaped_key = serde_json::to_string(key)
                    .map_err(|error| crate::storage::db::internal_error("canonical key", error))?;
                out.push_str(&escaped_key);
                out.push(':');
                write_value(&map[key], out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn write_number(number: &serde_json::Number, out: &mut String) -> Result<(), ApiError> {
    if let Some(value) = number.as_i64() {
        out.push_str(&value.to_string());
        return Ok(());
    }
    if let Some(value) = number.as_u64() {
        out.push_str(&value.to_string());
        return Ok(());
    }
    let Some(value) = number.as_f64() else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "canonical JSON number is not representable",
        ));
    };
    if !value.is_finite() {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "canonical JSON numbers must be finite",
        ));
    }
    if value == 0.0 {
        out.push('0');
        return Ok(());
    }
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        out.push_str(&(value as i64).to_string());
        return Ok(());
    }
    // Rust's Display for f64 emits the shortest decimal that round-trips.
    out.push_str(&format!("{value}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_are_shortest_roundtrip_without_fraction_for_integers() {
        let value = json!({ "fps": 12.0, "duration": 83.33333333333333, "zero": 0.0, "half": 0.5, "int": 7 });
        let text = canonical_json_string(&value).unwrap();
        assert!(text.contains("\"fps\":12"), "{text}");
        assert!(!text.contains("12.0"), "{text}");
        assert!(text.contains("\"duration\":83.33333333333333"), "{text}");
        assert!(text.contains("\"zero\":0"), "{text}");
        assert!(text.contains("\"half\":0.5"), "{text}");
        assert!(text.contains("\"int\":7"), "{text}");
    }

    #[test]
    fn keys_sort_by_utf8_bytes_and_whitespace_is_absent() {
        let value = json!({"b": 1, "a": [2, {"z": true, "y": null}], "\u{4e0a}": "向上"});
        let text = canonical_json_string(&value).unwrap();
        assert_eq!(
            text,
            "{\"a\":[2,{\"y\":null,\"z\":true}],\"b\":1,\"上\":\"向上\"}"
        );
        assert!(!text.ends_with('\n'));
    }
}
