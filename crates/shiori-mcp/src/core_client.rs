//! Per-call data-channel connection to Core. Connections are not shared so a
//! Core restart or revoke is observed on the next request without stale state.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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

#[derive(Debug, Clone)]
pub struct LibraryBinding {
    pub dir: PathBuf,
    pub library_id: String,
}

#[derive(Clone)]
pub struct CoreConfig {
    pub runtime_dir: PathBuf,
    library: Option<LibraryBinding>,
    auth: Arc<AuthMode>,
}

enum AuthMode {
    Fixed(String),
    Auto {
        open_params: OpenSessionParams,
        token: Mutex<Option<String>>,
        persisted: AtomicBool,
    },
}

impl CoreConfig {
    pub fn new(runtime_dir: PathBuf, token: String) -> Self {
        Self {
            runtime_dir,
            library: None,
            auth: Arc::new(AuthMode::Fixed(token)),
        }
    }

    /// Self-service data session: opens one read-only session via
    /// `session.open` on first use and keeps it in the local user cache.
    pub fn auto(runtime_dir: PathBuf, open_params: OpenSessionParams) -> Self {
        Self {
            runtime_dir,
            library: None,
            auth: Arc::new(AuthMode::Auto {
                open_params,
                token: Mutex::new(None),
                persisted: AtomicBool::new(false),
            }),
        }
    }

    /// Binds this adapter to one library directory. Every session check then
    /// verifies Core serves the same library id, so switching libraries cannot
    /// silently route tool calls to a different library.
    pub fn with_library(mut self, library: LibraryBinding) -> Self {
        self.library = Some(library);
        self
    }

    pub fn library(&self) -> Option<&LibraryBinding> {
        self.library.as_ref()
    }

    pub fn is_auto(&self) -> bool {
        matches!(self.auth.as_ref(), AuthMode::Auto { .. })
    }

    /// Resolves a token for HTTP bearer auth and verifies it against Core so a
    /// stale cached or revoked session is replaced before the server starts.
    pub fn resolve_http_token(&self) -> Result<String, CoreError> {
        match self.auth.as_ref() {
            AuthMode::Fixed(token) => {
                if self.library.is_some() {
                    self.session_info()?;
                }
                Ok(token.clone())
            }
            AuthMode::Auto { .. } => {
                self.session_info()?;
                self.current_token()
            }
        }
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
                    if auto && attempt == 0 && session_retryable(&error) =>
                {
                    // The cached self-service session was revoked/expired, or
                    // Core now serves a different library; open a fresh
                    // read-only session and retry the request once.
                    self.reset_token();
                    if self.library.is_some() && method != "session.info" {
                        // Verify the replacement session's library before any
                        // business call is retried against it.
                        self.session_info()?;
                    }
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
        match self.call_typed::<SessionWhoAmIResult>("session.info", serde_json::json!({})) {
            Ok(info) => {
                self.verify_library_info(&info)?;
                self.persist_token();
                Ok(info)
            }
            Err(CoreError::Api(error)) if self.library.is_some() && is_scope_mismatch(&error) => {
                Err(library_mismatch_error(
                    self.library
                        .as_ref()
                        .map(|binding| binding.library_id.as_str()),
                    None,
                ))
            }
            Err(error) => Err(error),
        }
    }

    fn verify_library_info(&self, info: &SessionWhoAmIResult) -> Result<(), CoreError> {
        let Some(binding) = self.library.as_ref() else {
            return Ok(());
        };
        let served = info
            .session
            .as_ref()
            .map(|session| session.scope.library_id.as_str());
        if served != Some(binding.library_id.as_str()) {
            return Err(library_mismatch_error(
                Some(binding.library_id.as_str()),
                served,
            ));
        }
        Ok(())
    }

    fn cache_path(&self, open_params: &OpenSessionParams) -> Option<PathBuf> {
        session_cache_path(
            open_params,
            &self.runtime_dir,
            self.library
                .as_ref()
                .map(|binding| binding.library_id.as_str()),
        )
    }

    fn current_token(&self) -> Result<String, CoreError> {
        if let AuthMode::Fixed(token) = self.auth.as_ref() {
            return Ok(token.clone());
        }
        let AuthMode::Auto {
            open_params,
            token,
            persisted,
        } = self.auth.as_ref()
        else {
            unreachable!()
        };
        let cache_path = self.cache_path(open_params);
        let mut guard = token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(value) = guard.as_ref() {
            return Ok(value.clone());
        }
        if let Some(cached) = cache_path.as_deref().and_then(read_cached_token) {
            *guard = Some(cached.clone());
            persisted.store(true, Ordering::SeqCst);
            return Ok(cached);
        }
        let issued = ApiClient::open_session(&self.runtime_dir, open_params)?;
        *guard = Some(issued.token.clone());
        persisted.store(false, Ordering::SeqCst);
        Ok(issued.token)
    }

    fn persist_token(&self) {
        let AuthMode::Auto {
            open_params,
            token,
            persisted,
        } = self.auth.as_ref()
        else {
            return;
        };
        if persisted.load(Ordering::SeqCst) {
            return;
        }
        let Some(path) = self.cache_path(open_params) else {
            return;
        };
        let guard = token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(token) = guard.as_ref() {
            write_cached_token(&path, token);
            persisted.store(true, Ordering::SeqCst);
        }
    }

    fn reset_token(&self) {
        if let AuthMode::Auto {
            open_params,
            token,
            persisted,
        } = self.auth.as_ref()
        {
            let cache_path = self.cache_path(open_params);
            let mut guard = token
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = None;
            persisted.store(false, Ordering::SeqCst);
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

fn is_scope_mismatch(error: &ApiError) -> bool {
    error.code == ErrorCode::OutOfScope
        && error.details.get("reason").and_then(Value::as_str) == Some("scope_mismatch")
}

fn session_retryable(error: &ApiError) -> bool {
    session_rejected(error) || is_scope_mismatch(error)
}

fn library_mismatch_error(expected: Option<&str>, served: Option<&str>) -> CoreError {
    let mut error = ApiError::new(
        ErrorCode::Conflict,
        "configured library does not match the library served by Core",
    )
    .with_detail("reason", "library_mismatch");
    if let Some(expected) = expected {
        error = error.with_detail("expected_library_id", expected);
    }
    if let Some(served) = served {
        error = error.with_detail("served_library_id", served);
    }
    CoreError::Api(error)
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

fn session_cache_path(
    open_params: &OpenSessionParams,
    runtime_dir: &Path,
    library_id: Option<&str>,
) -> Option<PathBuf> {
    let root = cache_root()?;
    let runtime = runtime_dir.to_string_lossy();
    let identity = [
        match open_params.principal.kind {
            shiori_api::PrincipalKind::Ai => "ai",
            shiori_api::PrincipalKind::Human => "human",
        },
        open_params.principal.id.as_str(),
        open_params.adapter.as_str(),
        open_params.client_name.as_deref().unwrap_or(""),
        runtime.as_ref(),
        library_id.unwrap_or(""),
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
    }
    #[cfg(unix)]
    if result.is_ok() {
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
