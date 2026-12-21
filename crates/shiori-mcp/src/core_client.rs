//! Per-call data-channel connection to Core. Connections are not shared so a
//! Core restart or revoke is observed on the next request without stale state.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde_json::Value;
use shiori_api::{
    ApiClient, ApiError, ClientError, ErrorCode, OpenSessionParams, SessionWhoAmIResult,
};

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
    auth: Arc<AuthMode>,
}

enum AuthMode {
    Fixed(String),
    Auto {
        open_params: OpenSessionParams,
        cache_path: Option<PathBuf>,
        token: Mutex<Option<String>>,
    },
}

impl CoreConfig {
    pub fn new(runtime_dir: PathBuf, token: String) -> Self {
        Self {
            runtime_dir,
            auth: Arc::new(AuthMode::Fixed(token)),
        }
    }

    /// Self-service data session: opens one read-only session via
    /// `session.open` on first use and keeps it in the local user cache.
    pub fn auto(runtime_dir: PathBuf, open_params: OpenSessionParams) -> Self {
        let cache_path = session_cache_path(&open_params);
        Self {
            runtime_dir,
            auth: Arc::new(AuthMode::Auto {
                open_params,
                cache_path,
                token: Mutex::new(None),
            }),
        }
    }

    pub fn is_auto(&self) -> bool {
        matches!(self.auth.as_ref(), AuthMode::Auto { .. })
    }

    /// Resolves a token for HTTP bearer auth and verifies it against Core so a
    /// stale cached or revoked session is replaced before the server starts.
    pub fn resolve_http_token(&self) -> Result<String, CoreError> {
        if let AuthMode::Fixed(token) = self.auth.as_ref() {
            return Ok(token.clone());
        }
        for attempt in 0..2 {
            let token = self.current_token()?;
            let mut client = ApiClient::connect_data(&self.runtime_dir, token.clone())?;
            match client.session_info() {
                Ok(_) => return Ok(token),
                Err(ClientError::Api(error)) if attempt == 0 && session_rejected(&error) => {
                    self.reset_token();
                }
                Err(error) => return Err(CoreError::from(error)),
            }
        }
        Err(CoreError::Transport)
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
        let auto = self.is_auto();
        for attempt in 0..2 {
            let token = self.current_token()?;
            let mut client = ApiClient::connect_data(&self.runtime_dir, token)?;
            match client.call_value(method, params.clone(), idempotency_key) {
                Ok(value) => return Ok(value),
                Err(ClientError::Api(error))
                    if auto && attempt == 0 && session_rejected(&error) =>
                {
                    // The cached self-service session was revoked/expired (or
                    // Core was restored); open a fresh read-only session and
                    // retry the request once.
                    self.reset_token();
                }
                Err(error) => return Err(CoreError::from(error)),
            }
        }
        Err(CoreError::Transport)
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

    fn current_token(&self) -> Result<String, CoreError> {
        if let AuthMode::Fixed(token) = self.auth.as_ref() {
            return Ok(token.clone());
        }
        let AuthMode::Auto {
            open_params,
            cache_path,
            token,
        } = self.auth.as_ref()
        else {
            unreachable!()
        };
        let mut guard = token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(value) = guard.as_ref() {
            return Ok(value.clone());
        }
        if let Some(cached) = cache_path.as_deref().and_then(read_cached_token) {
            *guard = Some(cached.clone());
            return Ok(cached);
        }
        let issued = ApiClient::open_session(&self.runtime_dir, open_params)?;
        if let Some(path) = cache_path {
            write_cached_token(path, &issued.token);
        }
        *guard = Some(issued.token.clone());
        Ok(issued.token)
    }

    fn reset_token(&self) {
        if let AuthMode::Auto {
            cache_path, token, ..
        } = self.auth.as_ref()
        {
            let mut guard = token
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = None;
            if let Some(path) = cache_path {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn session_rejected(error: &ApiError) -> bool {
    error.code == ErrorCode::Unauthenticated
        && matches!(
            error.details.get("reason").and_then(Value::as_str),
            Some("invalid_token" | "session_revoked" | "session_expired")
        )
}

fn cache_root() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("SHIORI_STATE_DIR")
        && !value.is_empty()
    {
        return Some(PathBuf::from(value).join("shiori").join("mcp-sessions"));
    }
    #[cfg(unix)]
    {
        if let Some(value) = std::env::var_os("XDG_STATE_HOME")
            && !value.is_empty()
        {
            return Some(PathBuf::from(value).join("shiori").join("mcp-sessions"));
        }
        if let Some(value) = std::env::var_os("HOME")
            && !value.is_empty()
        {
            return Some(
                PathBuf::from(value)
                    .join(".local")
                    .join("state")
                    .join("shiori")
                    .join("mcp-sessions"),
            );
        }
    }
    #[cfg(windows)]
    {
        if let Some(value) = std::env::var_os("LOCALAPPDATA")
            && !value.is_empty()
        {
            return Some(PathBuf::from(value).join("Shiori").join("mcp-sessions"));
        }
    }
    None
}

fn session_cache_path(open_params: &OpenSessionParams) -> Option<PathBuf> {
    let root = cache_root()?;
    let identity = [
        match open_params.principal.kind {
            shiori_api::PrincipalKind::Ai => "ai",
            shiori_api::PrincipalKind::Human => "human",
        },
        open_params.principal.id.as_str(),
        open_params.adapter.as_str(),
        open_params.client_name.as_deref().unwrap_or(""),
    ];
    let mut hash = 0xcbf29ce484222325u64;
    for part in identity {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(root.join(format!("{hash:016x}.token")))
}

fn read_cached_token(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let token = content.trim();
    if token.is_empty() {
        return None;
    }
    Some(token.to_string())
}

fn write_cached_token(path: &Path, token: &str) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let temp_path = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temp_path)?;
        file.write_all(token.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        match fs::rename(&temp_path, path) {
            Ok(()) => Ok(()),
            Err(error) => {
                #[cfg(windows)]
                {
                    if path.exists() {
                        let _ = fs::remove_file(path);
                        if fs::rename(&temp_path, path).is_ok() {
                            return Ok(());
                        }
                    }
                }
                Err(error)
            }
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

pub fn parse_result<T: DeserializeOwned>(value: Value) -> Result<T, CoreError> {
    serde_json::from_value(value).map_err(|_error| {
        eprintln!("shiori-mcp: unexpected core response shape");
        CoreError::Transport
    })
}
