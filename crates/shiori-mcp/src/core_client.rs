//! Per-call data-channel connection to Core. Connections are not shared so a
//! Core restart or revoke is observed on the next request without stale state.

use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde_json::Value;
use shiori_api::{ApiClient, ApiError, ClientError, ErrorCode, SessionWhoAmIResult};

#[derive(Debug)]
pub enum CoreError {
    Api(ApiError),
    Transport,
}

impl From<ClientError> for CoreError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::Api(error) => CoreError::Api(error),
            ClientError::Io(_) | ClientError::Protocol(_) | ClientError::FrameTooLarge { .. } => {
                CoreError::Transport
            }
        }
    }
}

impl CoreError {
    pub fn into_api(self) -> ApiError {
        match self {
            CoreError::Api(error) => error,
            CoreError::Transport => {
                eprintln!("shiori-mcp: core transport error");
                ApiError::new(ErrorCode::Internal, "internal error")
            }
        }
    }
}

#[derive(Clone)]
pub struct CoreConfig {
    pub runtime_dir: PathBuf,
    pub token: String,
}

impl CoreConfig {
    pub fn new(runtime_dir: PathBuf, token: String) -> Self {
        Self { runtime_dir, token }
    }

    pub fn call_value(&self, method: &str, params: Value) -> Result<Value, CoreError> {
        self.call_value_with_key(method, params, None)
    }

    pub fn call_value_with_key(
        &self,
        method: &str,
        params: Value,
        idempotency_key: Option<&str>,
    ) -> Result<Value, CoreError> {
        let mut client = ApiClient::connect_data(&self.runtime_dir, self.token.clone())?;
        client
            .call_value(method, params, idempotency_key)
            .map_err(CoreError::from)
    }

    pub fn call_typed<R: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<R, CoreError> {
        let value = self.call_value(method, params)?;
        parse_result(value)
    }

    pub fn session_info(&self) -> Result<SessionWhoAmIResult, CoreError> {
        self.call_typed("session.info", serde_json::json!({}))
    }
}

pub fn parse_result<T: DeserializeOwned>(value: Value) -> Result<T, CoreError> {
    serde_json::from_value(value).map_err(|_error| {
        eprintln!("shiori-mcp: unexpected core response shape");
        CoreError::Transport
    })
}
