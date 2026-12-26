use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::env::clear_shiori_env;
use crate::wait::{cli_timeout, poll_interval};

#[derive(Clone, Debug)]
pub struct CliRunner {
    bin: PathBuf,
    core_bin: Option<PathBuf>,
    envs: Vec<(OsString, OsString)>,
    cwd: Option<PathBuf>,
    inherit_shiori: bool,
    timeout: Duration,
}

impl CliRunner {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            core_bin: None,
            envs: Vec::new(),
            cwd: None,
            inherit_shiori: false,
            timeout: cli_timeout(),
        }
    }

    pub fn core_bin(mut self, core_bin: impl Into<PathBuf>) -> Self {
        self.core_bin = Some(core_bin.into());
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.envs.push((key.into(), value.into()));
        self
    }

    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Opts out of clearing inherited SHIORI_* variables for tests that
    /// explicitly verify environment precedence.
    pub fn inherit_shiori_env(mut self) -> Self {
        self.inherit_shiori = true;
        self
    }

    /// Builds a preconfigured Command for tests that must spawn a child and
    /// interact with it while it runs.
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.bin);
        self.configure(&mut command);
        command
    }

    fn configure(&self, command: &mut Command) {
        if !self.inherit_shiori {
            clear_shiori_env(command);
        }
        if let Some(core_bin) = &self.core_bin {
            command.env("SHIORI_CORE_BIN", core_bin);
        }
        for (key, value) in &self.envs {
            command.env(key, value);
        }
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
    }

    pub fn run<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<OsString> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_os_string())
            .collect();
        let mut command = self.command();
        command.args(&args);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());

        let mut child = command.spawn().unwrap_or_else(|error| {
            panic!("spawn {}: {error}", self.bin.display());
        });
        let mut stdout_pipe = child.stdout.take().expect("piped stdout");
        let mut stderr_pipe = child.stderr.take().expect("piped stderr");
        let stdout_reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut bytes);
            bytes
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut bytes);
            bytes
        });

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait().expect("try_wait cli") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let stdout = stdout_reader.join().unwrap_or_default();
                    let stderr = stderr_reader.join().unwrap_or_default();
                    panic!(
                        "command timed out after {:?}: {} {:?}\nstdout:\n{}\nstderr:\n{}",
                        self.timeout,
                        self.bin.display(),
                        args,
                        String::from_utf8_lossy(&stdout),
                        String::from_utf8_lossy(&stderr)
                    );
                }
                None => std::thread::sleep(poll_interval()),
            }
        };
        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        Output {
            status,
            stdout,
            stderr,
        }
    }

    pub fn run_json<I, S>(&self, args: I) -> Value
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<OsString> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_os_string())
            .collect();
        let output = self.run(&args);
        crate::assert::parse_json_output(&output)
    }
}

/// Convenience constructor for tests of the `shiori` CLI: locates the
/// sibling `shiori-core` binary as well.
pub fn for_shiori_bin(shiori_bin: impl Into<PathBuf>) -> CliRunner {
    let shiori_bin = shiori_bin.into();
    let core_bin = crate::bins::sibling_core_bin(&shiori_bin);
    CliRunner::new(shiori_bin).core_bin(core_bin)
}
