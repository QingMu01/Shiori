//! Standalone MCP adapter for Shiori (docs/contracts/mcp.md).
//!
//! The default mode speaks newline-delimited JSON-RPC over stdio. The `http`
//! subcommand serves the same server state over authenticated loopback HTTP.
//! stdout in stdio mode carries protocol messages only; diagnostics go to
//! stderr and never include the session token, request bodies or runtime paths.

mod core_client;
mod core_launch;
mod http;
mod resources;
mod schema;
mod server;
mod tools;

use std::env;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use shiori_api::{OpenSessionParams, PrincipalKind, PrincipalRef};

use crate::core_client::{CoreConfig, LibraryBinding};
use crate::http::{AllowedOrigin, HttpOptions};
use crate::server::McpServer;

fn main() {
    let code = run();
    std::process::exit(code);
}

fn run() -> i32 {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("http") {
        return run_http(&args[1..]);
    }
    run_stdio(&args)
}

fn run_stdio(args: &[String]) -> i32 {
    let config = match load_config(args) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("shiori-mcp: {message}");
            return 2;
        }
    };
    if config.library().is_some()
        && let Err(error) = core_launch::ensure_core(&config)
    {
        eprintln!("shiori-mcp: {}", error.message());
        return error.exit_code();
    }
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    let mut server = McpServer::new(config);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                eprintln!("shiori-mcp: failed to read stdin");
                break;
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let messages = server.handle_line(trimmed);
        if messages.is_empty() {
            continue;
        }
        let mut failed = false;
        for message in messages {
            let Ok(serialized) = serde_json::to_string(&message) else {
                eprintln!("shiori-mcp: failed to encode JSON-RPC response");
                continue;
            };
            if writeln!(writer, "{serialized}").is_err() {
                eprintln!("shiori-mcp: failed to write stdout");
                failed = true;
                break;
            }
        }
        if failed || writer.flush().is_err() {
            if !failed {
                eprintln!("shiori-mcp: failed to write stdout");
            }
            break;
        }
    }
    0
}

fn run_http(args: &[String]) -> i32 {
    let options = match load_http_options(args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("shiori-mcp: {message}");
            return 2;
        }
    };
    if options.core.library().is_some()
        && let Err(error) = core_launch::ensure_core(&options.core)
    {
        eprintln!("shiori-mcp: {}", error.message());
        return error.exit_code();
    }
    http::serve(options)
}

fn load_config(args: &[String]) -> Result<CoreConfig, String> {
    let mut runtime_dir: Option<PathBuf> = None;
    let mut library_dir: Option<String> = None;
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        if argument == "--runtime-dir" {
            let Some(value) = args.next() else {
                return Err("--runtime-dir requires a path".to_string());
            };
            if value.is_empty() {
                return Err("--runtime-dir requires a path".to_string());
            }
            runtime_dir = Some(PathBuf::from(value));
        } else if let Some(value) = argument.strip_prefix("--runtime-dir=") {
            if value.is_empty() {
                return Err("--runtime-dir requires a path".to_string());
            }
            runtime_dir = Some(PathBuf::from(value));
        } else if argument == "--library" {
            let Some(value) = args.next() else {
                return Err("--library requires a path".to_string());
            };
            library_dir = Some(value.clone());
        } else if let Some(value) = argument.strip_prefix("--library=") {
            if value.is_empty() {
                return Err("--library requires a path".to_string());
            }
            library_dir = Some(value.to_string());
        } else {
            return Err("unexpected argument".to_string());
        }
    }
    let library = match library_dir.or_else(|| env_text("SHIORI_LIBRARY_DIR")) {
        Some(path) => Some(core_launch::validate_library_dir(&path)?),
        None => None,
    };
    let runtime_dir = match runtime_dir {
        Some(path) => path,
        None => match env::var_os("SHIORI_RUNTIME_DIR") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ if library.is_some() => core_launch::default_runtime_dir(),
            _ => return Err("SHIORI_LIBRARY_DIR or SHIORI_RUNTIME_DIR is not set".to_string()),
        },
    };
    build_core_config(runtime_dir, library)
}

fn load_token() -> Result<Option<String>, String> {
    match env::var("SHIORI_SESSION_TOKEN") {
        Ok(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_string())),
        _ => Ok(None),
    }
}

fn env_text(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn load_identity() -> Result<OpenSessionParams, String> {
    let kind = match env_text("SHIORI_PRINCIPAL_KIND").as_deref() {
        None | Some("ai") => PrincipalKind::Ai,
        Some("human") => PrincipalKind::Human,
        Some(_) => {
            return Err("SHIORI_PRINCIPAL_KIND must be ai or human".to_string());
        }
    };
    let id = env_text("SHIORI_PRINCIPAL_ID").unwrap_or_else(|| "mcp-client".to_string());
    let adapter = env_text("SHIORI_ADAPTER").unwrap_or_else(|| "mcp".to_string());
    Ok(OpenSessionParams {
        principal: PrincipalRef {
            kind,
            id,
            display_name: env_text("SHIORI_PRINCIPAL_DISPLAY_NAME"),
        },
        adapter,
        client_name: env_text("SHIORI_CLIENT_NAME"),
    })
}

fn build_core_config(
    runtime_dir: PathBuf,
    library: Option<LibraryBinding>,
) -> Result<CoreConfig, String> {
    let config = match load_token()? {
        Some(token) => CoreConfig::new(runtime_dir, token),
        None => CoreConfig::auto(runtime_dir, load_identity()?),
    };
    Ok(match library {
        Some(library) => config.with_library(library),
        None => config,
    })
}

fn load_http_options(args: &[String]) -> Result<HttpOptions, String> {
    let mut runtime_dir: Option<PathBuf> = None;
    let mut library_dir: Option<String> = None;
    let mut listen: Option<String> = None;
    let mut allowed_origins: Vec<AllowedOrigin> = Vec::new();
    let mut ready_file: Option<PathBuf> = None;
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        if argument == "--runtime-dir" {
            let Some(value) = args.next() else {
                return Err("--runtime-dir requires a path".to_string());
            };
            if value.is_empty() {
                return Err("--runtime-dir requires a path".to_string());
            }
            runtime_dir = Some(PathBuf::from(value));
        } else if let Some(value) = argument.strip_prefix("--runtime-dir=") {
            if value.is_empty() {
                return Err("--runtime-dir requires a path".to_string());
            }
            runtime_dir = Some(PathBuf::from(value));
        } else if argument == "--library" {
            let Some(value) = args.next() else {
                return Err("--library requires a path".to_string());
            };
            if value.is_empty() {
                return Err("--library requires a path".to_string());
            }
            library_dir = Some(value.clone());
        } else if let Some(value) = argument.strip_prefix("--library=") {
            if value.is_empty() {
                return Err("--library requires a path".to_string());
            }
            library_dir = Some(value.to_string());
        } else if argument == "--listen" {
            let Some(value) = args.next() else {
                return Err("--listen requires an IP:PORT value".to_string());
            };
            listen = Some(value.clone());
        } else if let Some(value) = argument.strip_prefix("--listen=") {
            listen = Some(value.to_string());
        } else if argument == "--allow-origin" {
            let Some(value) = args.next() else {
                return Err("--allow-origin requires an origin value".to_string());
            };
            allowed_origins.push(
                http::parse_allowed_origin(value)
                    .map_err(|_| "invalid --allow-origin value".to_string())?,
            );
        } else if let Some(value) = argument.strip_prefix("--allow-origin=") {
            allowed_origins.push(
                http::parse_allowed_origin(value)
                    .map_err(|_| "invalid --allow-origin value".to_string())?,
            );
        } else if argument == "--ready-file" {
            let Some(value) = args.next() else {
                return Err("--ready-file requires a path".to_string());
            };
            if value.is_empty() {
                return Err("--ready-file requires a path".to_string());
            }
            ready_file = Some(PathBuf::from(value));
        } else if let Some(value) = argument.strip_prefix("--ready-file=") {
            if value.is_empty() {
                return Err("--ready-file requires a path".to_string());
            }
            ready_file = Some(PathBuf::from(value));
        } else {
            // Never echo unknown arguments: a caller might pass a token there.
            return Err("unexpected argument".to_string());
        }
    }
    let library = match library_dir.or_else(|| env_text("SHIORI_LIBRARY_DIR")) {
        Some(path) => Some(core_launch::validate_library_dir(&path)?),
        None => None,
    };
    let runtime_dir = match runtime_dir {
        Some(path) => path,
        None => match env::var_os("SHIORI_RUNTIME_DIR") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ if library.is_some() => core_launch::default_runtime_dir(),
            _ => return Err("SHIORI_LIBRARY_DIR or SHIORI_RUNTIME_DIR is not set".to_string()),
        },
    };
    let core = build_core_config(runtime_dir, library)?;
    let listen_text = listen.ok_or_else(|| "--listen is required".to_string())?;
    let listen =
        http::parse_listen(&listen_text).map_err(|_| "invalid --listen value".to_string())?;
    Ok(HttpOptions {
        core,
        listen,
        allowed_origins,
        ready_file,
    })
}
