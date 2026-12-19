//! Standalone MCP adapter for Shiori (docs/contracts/mcp.md).
//!
//! The default mode speaks newline-delimited JSON-RPC over stdio. The `http`
//! subcommand serves the same server state over authenticated loopback HTTP.
//! stdout in stdio mode carries protocol messages only; diagnostics go to
//! stderr and never include the session token, request bodies or runtime paths.

mod core_client;
mod http;
mod resources;
mod schema;
mod server;
mod tools;

use std::env;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use crate::core_client::CoreConfig;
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
    http::serve(options)
}

fn load_config(args: &[String]) -> Result<CoreConfig, String> {
    let mut runtime_dir: Option<PathBuf> = None;
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        if argument == "--runtime-dir" {
            let Some(value) = args.next() else {
                return Err("--runtime-dir requires a path".to_string());
            };
            runtime_dir = Some(PathBuf::from(value));
        } else if let Some(value) = argument.strip_prefix("--runtime-dir=") {
            if value.is_empty() {
                return Err("--runtime-dir requires a path".to_string());
            }
            runtime_dir = Some(PathBuf::from(value));
        } else {
            return Err("unexpected argument".to_string());
        }
    }
    let runtime_dir = match runtime_dir {
        Some(path) => path,
        None => match env::var_os("SHIORI_RUNTIME_DIR") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => return Err("SHIORI_RUNTIME_DIR is not set".to_string()),
        },
    };
    let token = load_token()?;
    Ok(CoreConfig::new(runtime_dir, token))
}

fn load_token() -> Result<String, String> {
    match env::var("SHIORI_SESSION_TOKEN") {
        Ok(value) if !value.trim().is_empty() => Ok(value.trim().to_string()),
        _ => Err("SHIORI_SESSION_TOKEN is not set".to_string()),
    }
}

fn load_http_options(args: &[String]) -> Result<HttpOptions, String> {
    let mut runtime_dir: Option<PathBuf> = None;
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
    let runtime_dir = match runtime_dir {
        Some(path) => path,
        None => match env::var_os("SHIORI_RUNTIME_DIR") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => return Err("SHIORI_RUNTIME_DIR is not set".to_string()),
        },
    };
    let token = load_token()?;
    let listen_text = listen.ok_or_else(|| "--listen is required".to_string())?;
    let listen =
        http::parse_listen(&listen_text).map_err(|_| "invalid --listen value".to_string())?;
    Ok(HttpOptions {
        core: CoreConfig::new(runtime_dir, token),
        listen,
        allowed_origins,
        ready_file,
    })
}
