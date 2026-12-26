//! Core process and local channels: shared state, the NDJSON server, local
//! endpoints, request dispatch, the capability matrix and sessions.
//!
//! `error` holds startup/exit-code errors, `log` the structured diagnostics and
//! `fault` the crash-injection points used by recovery tests.

pub mod auth;
pub mod dispatch;
pub mod endpoint;
pub mod error;
pub mod fault;
pub mod lock;
pub mod log;
pub mod params;
pub mod quota;
pub mod runtime;
pub mod server;
pub mod sessions;
pub mod shutdown;
pub mod state;
