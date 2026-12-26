use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use shiori_core::process::error::{StartupError, StartupErrorKind};
use shiori_core::{CoreOptions, run_daemon};

const USAGE: &str = "usage: shiori-core --library <dir> --runtime-dir <dir> [--data-listen <ip:port>] [--admin-listen <ip:port>]\n\nRuns the Shiori Core daemon in the foreground.";

fn parse_args() -> Result<Option<CoreOptions>, StartupError> {
    let mut args = std::env::args().skip(1);
    let mut library: Option<PathBuf> = None;
    let mut runtime: Option<PathBuf> = None;
    let mut data_listen: Option<SocketAddr> = None;
    let mut admin_listen: Option<SocketAddr> = None;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return Ok(None);
        }
        if arg == "--version" || arg == "-V" {
            println!("shiori-core {}", env!("CARGO_PKG_VERSION"));
            return Ok(None);
        }
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (arg, None),
        };
        match flag.as_str() {
            "--library" | "--runtime-dir" | "--data-listen" | "--admin-listen" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => args.next().ok_or_else(|| {
                        StartupError::new(
                            StartupErrorKind::InvalidArguments,
                            format!("missing value for {flag}\n{USAGE}"),
                        )
                    })?,
                };
                if value.is_empty() {
                    return Err(StartupError::new(
                        StartupErrorKind::InvalidArguments,
                        format!("empty value for {flag}\n{USAGE}"),
                    ));
                }
                if flag == "--data-listen" || flag == "--admin-listen" {
                    let addr: SocketAddr = value.parse().map_err(|_| {
                        StartupError::new(
                            StartupErrorKind::InvalidArguments,
                            format!(
                                "{flag} must be an IP:PORT literal address, got `{value}`\n{USAGE}"
                            ),
                        )
                    })?;
                    let target = if flag == "--data-listen" {
                        &mut data_listen
                    } else {
                        &mut admin_listen
                    };
                    if target.replace(addr).is_some() {
                        return Err(StartupError::new(
                            StartupErrorKind::InvalidArguments,
                            format!("{flag} was provided more than once\n{USAGE}"),
                        ));
                    }
                    continue;
                }
                let target = if flag == "--library" {
                    &mut library
                } else {
                    &mut runtime
                };
                if target.replace(PathBuf::from(value)).is_some() {
                    return Err(StartupError::new(
                        StartupErrorKind::InvalidArguments,
                        format!("{flag} was provided more than once\n{USAGE}"),
                    ));
                }
            }
            other => {
                return Err(StartupError::new(
                    StartupErrorKind::InvalidArguments,
                    format!("unknown argument `{other}`\n{USAGE}"),
                ));
            }
        }
    }
    let Some(library) = library else {
        return Err(StartupError::new(
            StartupErrorKind::InvalidArguments,
            format!("missing required --library <dir>\n{USAGE}"),
        ));
    };
    let runtime = runtime.or_else(|| {
        std::env::var_os("SHIORI_RUNTIME_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let Some(runtime) = runtime else {
        return Err(StartupError::new(
            StartupErrorKind::InvalidArguments,
            format!("missing required --runtime-dir <dir>\n{USAGE}"),
        ));
    };
    Ok(Some(CoreOptions {
        library_dir: library,
        runtime_dir: runtime,
        data_listen,
        admin_listen,
    }))
}

fn main() -> ExitCode {
    match parse_args() {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(options)) => match run_daemon(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("shiori-core: {error}");
                ExitCode::from(error.exit_code())
            }
        },
        Err(error) => {
            eprintln!("shiori-core: {error}");
            ExitCode::from(error.exit_code())
        }
    }
}
