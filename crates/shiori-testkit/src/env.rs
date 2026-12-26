use std::ffi::OsString;
use std::process::Command;

/// Removes developer-machine SHIORI_* overrides before a test configures its
/// own environment explicitly.
pub fn clear_shiori_env(command: &mut Command) {
    let keys: Vec<OsString> = std::env::vars_os()
        .filter_map(|(key, _)| key.to_string_lossy().starts_with("SHIORI_").then_some(key))
        .collect();
    for key in keys {
        command.env_remove(key);
    }
}
