//! Shiori core library and daemon entry points.
//!
//! The system design lives in `docs/DESIGN.md`, the API contract in
//! `docs/contracts/core-api.md`. This crate owns authoritative library state,
//! the local NDJSON server, session management and the capability matrix.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use shiori_api::Channel;

pub(crate) mod access;
pub mod analysis;
pub mod approvals;
pub mod assets;
pub mod audit_read;
pub mod auth;
pub mod backup;
pub mod blob;
pub mod candidates;
pub mod canonical_json;
pub mod collab;
pub mod collections;
pub mod content;
pub mod controlled_terms;
pub mod db;
pub mod derived;
pub mod detect;
pub mod dispatch;
pub mod endpoint;
pub mod error;
pub mod export;
pub mod export_manifest;
pub mod fault;
pub mod field_policy;
pub mod frames;
pub mod fsutil;
pub mod import;
pub mod import_roots;
pub mod jobs;
pub mod library;
pub mod lock;
pub mod log;
pub mod maintenance;
pub mod media;
pub mod media_index;
pub mod metadata;
pub mod metadata_commands;
pub mod params;
pub mod placement;
pub mod preview;
pub mod processor;
pub mod quota;
pub mod retention;
pub(crate) mod rights;
pub mod runtime;
pub mod samples;
pub mod save_as;
pub mod search;
pub mod search_service;
pub mod search_service_core;
pub mod server;
pub mod sessions;
pub mod shutdown;
pub mod similar;
pub mod state;
pub mod store;
pub mod tag_promotion;
pub mod tenant;
#[doc(hidden)]
pub mod test_support;
pub mod time;
pub mod timed;
pub mod transfer;
pub mod upload;
pub mod worker;

use crate::error::{StartupError, StartupErrorKind};
use crate::library::Library;
use crate::lock::LibraryLock;
use crate::runtime::Runtime;
use crate::shutdown::Shutdown;
use crate::state::CoreState;

pub struct CoreOptions {
    pub library_dir: PathBuf,
    pub runtime_dir: PathBuf,
    /// Optional TCP listener addresses (`--data-listen` / `--admin-listen`).
    pub data_listen: Option<SocketAddr>,
    pub admin_listen: Option<SocketAddr>,
}

pub fn run_daemon(options: CoreOptions) -> Result<(), StartupError> {
    let library_dir = std::path::absolute(&options.library_dir).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!(
                "failed to resolve library path {}",
                options.library_dir.display()
            ),
            error,
        )
    })?;
    let runtime_dir = std::path::absolute(&options.runtime_dir).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!(
                "failed to resolve runtime path {}",
                options.runtime_dir.display()
            ),
            error,
        )
    })?;
    if let Some(addr) = options.admin_listen {
        endpoint::check_bind_security(addr, Channel::Admin)?;
    }
    if let Some(addr) = options.data_listen {
        endpoint::check_bind_security(addr, Channel::Data)?;
    }
    if fsutil::paths_overlap(&library_dir, &runtime_dir).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            "failed to compare library and runtime paths",
            error,
        )
    })? {
        return Err(StartupError::new(
            StartupErrorKind::InvalidArguments,
            format!(
                "runtime directory {} must not overlap library directory {}",
                runtime_dir.display(),
                library_dir.display()
            ),
        ));
    }
    fsutil::ensure_private_dir(&library_dir)?;

    // The single-instance lock must be held before opening the library,
    // migrating the schema or touching any endpoint.
    let _lock = LibraryLock::acquire(&library_dir)?;

    let (library, database) = Library::open_or_init(&library_dir)?;
    let runtime = Runtime::prepare(&runtime_dir)?;

    if let Err(error) = endpoint::cleanup_stale(runtime.dir()) {
        return Err(io_startup_error(
            StartupErrorKind::Runtime,
            "failed to clean stale runtime endpoints",
            error,
        ));
    }

    let library_id = library.library_id().to_string();
    let library_root_string = library.root().to_string_lossy().into_owned();
    let admin_listener = endpoint::bind_listener(runtime.dir(), Channel::Admin, &library_id)
        .map_err(|error| {
            io_startup_error(
                StartupErrorKind::Runtime,
                "failed to bind admin endpoint",
                error,
            )
        })?;
    let data_listener = match endpoint::bind_listener(runtime.dir(), Channel::Data, &library_id) {
        Ok(listener) => listener,
        Err(error) => {
            endpoint::cleanup_endpoints(runtime.dir());
            return Err(io_startup_error(
                StartupErrorKind::Runtime,
                "failed to bind data endpoint",
                error,
            ));
        }
    };
    let admin_tcp_listener = match options.admin_listen {
        Some(addr) => match endpoint::Listener::bind_tcp(addr) {
            Ok(listener) => Some(listener),
            Err(error) => {
                endpoint::cleanup_endpoints(runtime.dir());
                return Err(io_startup_error(
                    StartupErrorKind::Runtime,
                    "failed to bind admin TCP endpoint",
                    error,
                ));
            }
        },
        None => None,
    };
    let data_tcp_listener = match options.data_listen {
        Some(addr) => match endpoint::Listener::bind_tcp(addr) {
            Ok(listener) => Some(listener),
            Err(error) => {
                drop(admin_tcp_listener);
                endpoint::cleanup_endpoints(runtime.dir());
                return Err(io_startup_error(
                    StartupErrorKind::Runtime,
                    "failed to bind data TCP endpoint",
                    error,
                ));
            }
        },
        None => None,
    };
    let admin_listen_addr = admin_tcp_listener
        .as_ref()
        .and_then(endpoint::Listener::tcp_addr);
    let data_listen_addr = data_tcp_listener
        .as_ref()
        .and_then(endpoint::Listener::tcp_addr);
    let descriptor_result = (|| -> std::io::Result<()> {
        if let Some(addr) = admin_listen_addr {
            endpoint::write_tcp_descriptor(runtime.dir(), Channel::Admin, addr)?;
        }
        if let Some(addr) = data_listen_addr {
            endpoint::write_tcp_descriptor(runtime.dir(), Channel::Data, addr)?;
        }
        Ok(())
    })();
    if let Err(error) = descriptor_result {
        drop(admin_tcp_listener);
        drop(data_tcp_listener);
        endpoint::cleanup_endpoints(runtime.dir());
        return Err(io_startup_error(
            StartupErrorKind::Runtime,
            "failed to write TCP endpoint descriptor",
            error,
        ));
    }
    let admin_listen = admin_listen_addr.map(|addr| addr.to_string());
    let data_listen = data_listen_addr.map(|addr| addr.to_string());

    install_signal_handlers();
    let shutdown = Arc::new(Shutdown::default());
    let state = Arc::new(CoreState {
        library,
        db: database,
        runtime_dir: runtime.dir().to_path_buf(),
        admin_token: runtime.admin_token().to_string(),
        started_at: time::now_rfc3339(),
        shutdown: shutdown.clone(),
        quota: crate::quota::QuotaTracker::default(),
        data_listen: data_listen.clone(),
        admin_listen: admin_listen.clone(),
    });

    log::info(
        "core_started",
        &[
            ("pid", Value::from(std::process::id())),
            ("library_id", Value::String(library_id)),
            ("library_path", Value::String(library_root_string)),
            (
                "runtime_dir",
                Value::String(runtime.dir().to_string_lossy().into_owned()),
            ),
            ("data_listen", admin_optional_value(&data_listen)),
            ("admin_listen", admin_optional_value(&admin_listen)),
        ],
    );

    import::register_default_runner();
    export::register_default_runner();
    save_as::register_default_runner();
    media_index::register_default_runner();

    // Recover interrupted analysis work before accepting any requests so only
    // rows left by the previous process are marked unknown.
    if let Err(error) = analysis::recover_analysis(&state) {
        log::error(
            "analysis_recovery_failed",
            &[
                ("error_code", Value::String(error.code.as_str().to_string())),
                ("detail", Value::String(error.to_string())),
            ],
        );
    }

    let worker_handle = match worker::spawn(state.clone()) {
        Ok(handle) => Some(handle),
        Err(error) => {
            log::error(
                "worker_spawn_failed",
                &[("detail", Value::String(error.to_string()))],
            );
            None
        }
    };
    let analysis_handle = match analysis::spawn_scheduler(state.clone()) {
        Ok(handle) => Some(handle),
        Err(error) => {
            log::error(
                "analysis_scheduler_spawn_failed",
                &[("detail", Value::String(error.to_string()))],
            );
            None
        }
    };
    server::spawn_accept_loop(state.clone(), Channel::Admin, admin_listener);
    server::spawn_accept_loop(state.clone(), Channel::Data, data_listener);
    if let Some(listener) = admin_tcp_listener {
        server::spawn_accept_loop(state.clone(), Channel::Admin, listener);
    }
    if let Some(listener) = data_tcp_listener {
        server::spawn_accept_loop(state.clone(), Channel::Data, listener);
    }

    while !state.shutdown.is_requested() {
        if signal_requested() {
            state.shutdown.request();
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    log::info("core_stopping", &[("pid", Value::from(std::process::id()))]);
    if let Some(handle) = analysis_handle {
        let _ = handle.join();
    }
    if let Some(handle) = worker_handle {
        let _ = handle.join();
    }
    state.shutdown.wait_for_in_flight(Duration::from_secs(5));
    state.shutdown.wait_for_connections(Duration::from_secs(2));
    endpoint::cleanup_endpoints(runtime.dir());
    log::info("core_stopped", &[("pid", Value::from(std::process::id()))]);
    Ok(())
}

fn admin_optional_value(value: &Option<String>) -> Value {
    match value {
        Some(text) => Value::String(text.clone()),
        None => Value::Null,
    }
}

fn io_startup_error(
    kind: StartupErrorKind,
    context: &'static str,
    error: std::io::Error,
) -> StartupError {
    StartupError::with_source(kind, context, error)
}

#[cfg(unix)]
static SIGNAL_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_termination_signal(_signal: libc::c_int) {
    SIGNAL_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_signal_handlers() {
    SIGNAL_REQUESTED.store(false, Ordering::SeqCst);
    let handler = handle_termination_signal as *const () as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

#[cfg(unix)]
fn signal_requested() -> bool {
    SIGNAL_REQUESTED.load(Ordering::SeqCst)
}

#[cfg(not(unix))]
fn signal_requested() -> bool {
    false
}
