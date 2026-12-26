use std::fs;
use std::path::{Path, PathBuf};

use shiori_api::ApiClient;
use tempfile::TempDir;

use crate::process::CoreServer;

/// Standard temporary directory layout shared by Core-facing test suites.
/// Explicit Drop ordering stops the child before the temporary directory is
/// removed, which matters on Windows where open handles block deletion.
pub struct TestWorkspace {
    pub _tmp: TempDir,
    pub library: PathBuf,
    pub runtime: PathBuf,
    pub log: PathBuf,
    pub root: PathBuf,
    pub core: Option<CoreServer>,
}

impl TestWorkspace {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let root = tmp.path().join("import-root");
        fs::create_dir_all(&root).expect("create import root");
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            root,
            core: None,
        }
    }

    pub fn start_core(&mut self, core_bin: &Path, envs: &[(&str, &str)]) -> ApiClient {
        self.stop_core();
        let (process, admin) =
            CoreServer::start(core_bin, &self.library, &self.runtime, &self.log, envs);
        self.core = Some(process);
        admin
    }

    pub fn with_core(core_bin: &Path, envs: &[(&str, &str)]) -> (Self, ApiClient) {
        let mut workspace = Self::new();
        let admin = workspace.start_core(core_bin, envs);
        (workspace, admin)
    }

    pub fn stop_core(&mut self) {
        if let Some(mut process) = self.core.take() {
            process.stop();
        }
    }

    pub fn restart_core(&mut self, core_bin: &Path, envs: &[(&str, &str)]) -> ApiClient {
        self.stop_core();
        self.start_core(core_bin, envs)
    }

    pub fn core_mut(&mut self) -> Option<&mut CoreServer> {
        self.core.as_mut()
    }

    pub fn core_ref(&self) -> Option<&CoreServer> {
        self.core.as_ref()
    }
}

impl Default for TestWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TestWorkspace {
    fn drop(&mut self) {
        self.stop_core();
    }
}
