//! Startup errors and stable process exit codes for the Core daemon.

use std::fmt;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupErrorKind {
    InvalidArguments,
    AlreadyRunning,
    IncompatibleLibrary,
    Permission,
    Runtime,
    Internal,
}

impl StartupErrorKind {
    pub fn exit_code(self) -> u8 {
        match self {
            StartupErrorKind::Internal => 1,
            StartupErrorKind::InvalidArguments => 2,
            StartupErrorKind::AlreadyRunning => 3,
            StartupErrorKind::IncompatibleLibrary => 4,
            StartupErrorKind::Permission => 5,
            StartupErrorKind::Runtime => 6,
        }
    }
}

#[derive(Debug)]
pub struct StartupError {
    kind: StartupErrorKind,
    message: String,
    source: Option<io::Error>,
}

impl StartupError {
    pub fn new(kind: StartupErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            source: None,
        }
    }

    pub fn with_source(
        kind: StartupErrorKind,
        message: impl Into<String>,
        source: io::Error,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            source: Some(source),
        }
    }

    pub fn kind(&self) -> StartupErrorKind {
        self.kind
    }

    pub fn exit_code(&self) -> u8 {
        self.kind.exit_code()
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.source {
            Some(source) => write!(f, "{}: {source}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for StartupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

impl From<io::Error> for StartupError {
    fn from(error: io::Error) -> Self {
        StartupError::with_source(StartupErrorKind::Internal, "I/O error", error)
    }
}
