use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use shiori_api::ApiClient;

use crate::env::clear_shiori_env;
use crate::wait::{poll_interval, ready_timeout, stop_timeout};

const LOG_TAIL_CHARS: usize = 4000;

/// Owns a Core child process and guarantees it is terminated before its
/// workspace directory is removed.
pub struct CoreServer {
    child: Child,
    runtime: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl CoreServer {
    pub fn spawn(
        core_bin: &Path,
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> Self {
        Self::spawn_with_args(core_bin, library, runtime, log, &[], envs)
    }

    pub fn spawn_with_args(
        core_bin: &Path,
        library: &Path,
        runtime: &Path,
        log: &Path,
        extra_args: &[&str],
        envs: &[(&str, &str)],
    ) -> Self {
        if let Some(parent) = log.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|error| {
                panic!("create Core log parent {}: {error}", parent.display())
            });
        }
        let file = File::create(log)
            .unwrap_or_else(|error| panic!("create Core log {}: {error}", log.display()));
        let err_file = file
            .try_clone()
            .unwrap_or_else(|error| panic!("clone Core log {}: {error}", log.display()));
        let mut command = Command::new(core_bin);
        clear_shiori_env(&mut command);
        command
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .args(extra_args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file));
        for (key, value) in envs {
            command.env(key, value);
        }
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("spawn shiori-core {}: {error}", core_bin.display()));
        Self {
            child,
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        }
    }

    pub fn start(
        core_bin: &Path,
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
        let mut process = Self::spawn(core_bin, library, runtime, log, envs);
        let admin = process.wait_ready();
        (process, admin)
    }

    pub fn start_with_args(
        core_bin: &Path,
        library: &Path,
        runtime: &Path,
        log: &Path,
        extra_args: &[&str],
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
        let mut process = Self::spawn_with_args(core_bin, library, runtime, log, extra_args, envs);
        let admin = process.wait_ready();
        (process, admin)
    }

    pub fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + ready_timeout();
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait shiori-core") {
                self.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    read_log_tail(&self.log)
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&self.runtime)
                && client.admin_server_info().is_ok()
            {
                return client;
            }
            if Instant::now() >= deadline {
                let log = read_log_tail(&self.log);
                self.kill();
                panic!(
                    "core did not become ready within {:?}; log: {log}",
                    ready_timeout()
                );
            }
            std::thread::sleep(poll_interval());
        }
    }

    pub fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait shiori-core") {
                self.finished = true;
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(poll_interval());
        }
    }

    pub fn stop(&mut self) {
        if self.finished {
            return;
        }
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        if self.wait_exit(stop_timeout()).is_some() {
            return;
        }
        self.kill();
    }

    pub fn kill(&mut self) {
        if self.finished {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finished = true;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn runtime(&self) -> &Path {
        &self.runtime
    }

    pub fn log_path(&self) -> &Path {
        &self.log
    }

    pub fn log_tail(&self) -> String {
        read_log_tail(&self.log)
    }
}

impl Drop for CoreServer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn read_log_tail(path: &Path) -> String {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => return format!("<unreadable {}: {error}>", path.display()),
    };
    let char_count = text.chars().count();
    if char_count <= LOG_TAIL_CHARS {
        return text;
    }
    let skip = char_count - LOG_TAIL_CHARS;
    format!("...{}", text.chars().skip(skip).collect::<String>())
}

pub fn read_log(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}
