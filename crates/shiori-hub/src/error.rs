//! Stable hub-side error type. Core API errors keep their code/details and
//! are annotated with the library the call targeted.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{ApiError, ClientError};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub details: Value,
}

impl HubError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: json!({}),
        }
    }

    pub fn with_detail(mut self, key: &str, value: impl Into<Value>) -> Self {
        let mut object = match self.details {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        object.insert(key.to_string(), value.into());
        self.details = Value::Object(object);
        self
    }

    pub fn with_details(mut self, details: BTreeMap<String, Value>) -> Self {
        let mut object = match self.details {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        for (key, value) in details {
            object.insert(key, value);
        }
        self.details = Value::Object(object);
        self
    }

    pub fn to_value(&self) -> Value {
        json!({
            "error": {
                "code": self.code,
                "message": self.message,
                "details": self.details,
            }
        })
    }
}

impl std::fmt::Display for HubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for HubError {}

impl From<ApiError> for HubError {
    fn from(error: ApiError) -> Self {
        let mut details = Value::Object(
            error
                .details
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        );
        if let Value::Object(map) = &mut details {
            map.insert(
                "api_code".to_string(),
                Value::String(error.code.as_str().to_string()),
            );
        }
        Self {
            code: error.code.as_str().to_string(),
            message: error.message,
            details,
        }
    }
}

pub fn core_client_error(
    library_alias: &str,
    library_id: &str,
    context: &str,
    error: ClientError,
) -> HubError {
    match error {
        ClientError::Api(api) => HubError::from(api)
            .with_detail("library_alias", library_alias)
            .with_detail("library_id", library_id)
            .with_detail("context", context),
        ClientError::Io(io_error) => HubError::new(
            "library_offline",
            format!("library `{library_alias}` is offline: {io_error}"),
        )
        .with_detail("library_alias", library_alias)
        .with_detail("library_id", library_id)
        .with_detail("context", context),
        ClientError::Protocol(message) => HubError::new(
            "core_protocol_error",
            format!("library `{library_alias}` protocol error: {message}"),
        )
        .with_detail("library_alias", library_alias)
        .with_detail("library_id", library_id)
        .with_detail("context", context),
        ClientError::FrameTooLarge { size, max } => HubError::new(
            "frame_too_large",
            format!("library `{library_alias}` frame of {size} bytes exceeds {max}"),
        )
        .with_detail("library_alias", library_alias)
        .with_detail("library_id", library_id)
        .with_detail("context", context),
    }
}
