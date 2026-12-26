//! Minimal structured diagnostics to stderr.
//!
//! Logs carry identifiers, outcomes and timings only; tokens, secrets and
//! asset content are never passed to this module.

use serde_json::{Map, Value};

use crate::storage::time::now_rfc3339;

pub fn emit(level: &str, event: &str, fields: &[(&str, Value)]) {
    let mut object = Map::new();
    object.insert("at".to_string(), Value::String(now_rfc3339()));
    object.insert("level".to_string(), Value::String(level.to_string()));
    object.insert("event".to_string(), Value::String(event.to_string()));
    for (key, value) in fields {
        object.insert((*key).to_string(), value.clone());
    }
    match serde_json::to_string(&Value::Object(object)) {
        Ok(line) => eprintln!("{line}"),
        Err(_) => eprintln!("{{\"level\":\"error\",\"event\":\"log_encode_failed\"}}"),
    }
}

pub fn info(event: &str, fields: &[(&str, Value)]) {
    emit("info", event, fields);
}

pub fn warn(event: &str, fields: &[(&str, Value)]) {
    emit("warn", event, fields);
}

pub fn error(event: &str, fields: &[(&str, Value)]) {
    emit("error", event, fields);
}
