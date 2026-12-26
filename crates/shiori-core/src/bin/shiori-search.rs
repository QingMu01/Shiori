//! Independent read-only lexical search service (design §16.7, contract §8.68).
//!
//! Usage: shiori-search --snapshot PATH --listen IP:PORT [--ready-file FILE]
//!        [--shutdown-on-stdin-eof]
//!
//! The process only reads the derived snapshot file at the given path. It
//! never opens `catalog.db`, Blobs or any other library file.

use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use shiori_core::search::search_service::{
    load_snapshot_file, parse_loopback_listen, serve_listener,
};

const USAGE: &str = "usage: shiori-search --snapshot <path> --listen <ip:port> [--ready-file <path>] [--shutdown-on-stdin-eof]\n\nRuns the Shiori read-only derived snapshot search service on a literal loopback address.\n--shutdown-on-stdin-eof requests a graceful stop (ready-file cleanup) when stdin closes;\nUnix builds also stop on SIGINT/SIGTERM.";

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_signal(_signal: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_signal_handlers() {
    let handler = handle_signal as *const () as usize as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

struct Options {
    snapshot: PathBuf,
    listen: String,
    ready_file: Option<PathBuf>,
    shutdown_on_stdin_eof: bool,
}

fn watch_stdin_eof() {
    std::thread::spawn(|| {
        let mut stdin = std::io::stdin();
        let mut buffer = [0u8; 256];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        STOP_REQUESTED.store(true, Ordering::SeqCst);
    });
}

fn parse_args() -> Result<Option<Options>, String> {
    let mut args = std::env::args().skip(1);
    let mut snapshot: Option<PathBuf> = None;
    let mut listen: Option<String> = None;
    let mut ready_file: Option<PathBuf> = None;
    let mut shutdown_on_stdin_eof = false;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return Ok(None);
        }
        if arg == "--version" || arg == "-V" {
            println!("shiori-search {}", env!("CARGO_PKG_VERSION"));
            return Ok(None);
        }
        if arg == "--shutdown-on-stdin-eof" {
            shutdown_on_stdin_eof = true;
            continue;
        }
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (arg, None),
        };
        let known = matches!(flag.as_str(), "--snapshot" | "--listen" | "--ready-file");
        if !known {
            return Err(format!("unknown argument `{flag}`\n{USAGE}"));
        }
        let value = match inline_value {
            Some(value) => value,
            None => args
                .next()
                .ok_or_else(|| format!("missing value for {flag}\n{USAGE}"))?,
        };
        if value.is_empty() {
            return Err(format!("empty value for {flag}\n{USAGE}"));
        }
        match flag.as_str() {
            "--snapshot" => {
                if snapshot.replace(PathBuf::from(value)).is_some() {
                    return Err(format!("{flag} was provided more than once\n{USAGE}"));
                }
            }
            "--listen" => {
                if listen.replace(value).is_some() {
                    return Err(format!("{flag} was provided more than once\n{USAGE}"));
                }
            }
            "--ready-file" => {
                if ready_file.replace(PathBuf::from(value)).is_some() {
                    return Err(format!("{flag} was provided more than once\n{USAGE}"));
                }
            }
            _ => unreachable!(),
        }
    }
    let snapshot =
        snapshot.ok_or_else(|| format!("missing required --snapshot <path>\n{USAGE}"))?;
    let listen = listen.ok_or_else(|| format!("missing required --listen <ip:port>\n{USAGE}"))?;
    Ok(Some(Options {
        snapshot,
        listen,
        ready_file,
        shutdown_on_stdin_eof,
    }))
}

fn main() -> ExitCode {
    let options = match parse_args() {
        Ok(None) => return ExitCode::SUCCESS,
        Ok(Some(options)) => options,
        Err(message) => {
            eprintln!("shiori-search: {message}");
            return ExitCode::from(2);
        }
    };
    let listen = match parse_loopback_listen(&options.listen) {
        Ok(address) => address,
        Err(message) => {
            eprintln!("shiori-search: {message}");
            return ExitCode::from(2);
        }
    };
    // Validate the snapshot before binding so a missing or corrupt file fails
    // startup instead of advertising ready.
    if let Err(error) = load_snapshot_file(&options.snapshot) {
        eprintln!("shiori-search: snapshot unavailable: {}", error.message());
        return ExitCode::from(1);
    }
    let listener = match TcpListener::bind(listen) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("shiori-search: failed to bind loopback listener: {error}");
            return ExitCode::from(1);
        }
    };
    install_signal_handlers();
    if options.shutdown_on_stdin_eof {
        watch_stdin_eof();
    }
    match serve_listener(
        listener,
        &options.snapshot,
        options.ready_file.as_deref(),
        &STOP_REQUESTED,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shiori-search: server failed: {error}");
            ExitCode::from(1)
        }
    }
}
