use std::path::{Path, PathBuf};

pub fn exe_name(name: &str) -> String {
    if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Locates a binary built next to the current package's test binary.
pub fn sibling_bin(anchor_exe: &Path, name: &str) -> PathBuf {
    let parent = anchor_exe
        .parent()
        .unwrap_or_else(|| panic!("binary path has no parent: {}", anchor_exe.display()));
    let candidate = parent.join(exe_name(name));
    assert!(
        candidate.is_file(),
        "sibling binary {} not found; run `cargo test --workspace` or build the workspace first",
        candidate.display()
    );
    candidate
}

pub fn sibling_core_bin(anchor_exe: &Path) -> PathBuf {
    sibling_bin(anchor_exe, "shiori-core")
}

pub fn sibling_search_bin(anchor_exe: &Path) -> PathBuf {
    sibling_bin(anchor_exe, "shiori-search")
}

pub fn sibling_mcp_bin(anchor_exe: &Path) -> PathBuf {
    sibling_bin(anchor_exe, "shiori-mcp")
}

pub fn sibling_shiori_bin(anchor_exe: &Path) -> PathBuf {
    sibling_bin(anchor_exe, "shiori")
}

/// Resolves the binary built alongside the current integration test target.
/// Macros expand at the call site so Cargo's `CARGO_BIN_EXE_*` variables are
/// resolved for the package that owns the binary.
#[macro_export]
macro_rules! shiori_core_bin {
    () => {
        ::std::path::PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
    };
}

#[macro_export]
macro_rules! shiori_search_bin {
    () => {
        ::std::path::PathBuf::from(env!("CARGO_BIN_EXE_shiori-search"))
    };
}

#[macro_export]
macro_rules! shiori_cli_bin {
    () => {
        ::std::path::PathBuf::from(env!("CARGO_BIN_EXE_shiori"))
    };
}

#[macro_export]
macro_rules! shiori_mcp_bin {
    () => {
        ::std::path::PathBuf::from(env!("CARGO_BIN_EXE_shiori-mcp"))
    };
}
