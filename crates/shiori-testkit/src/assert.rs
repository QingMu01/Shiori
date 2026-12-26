use std::fmt::Debug;
use std::path::{Component, Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use shiori_api::{ApiError, ClientError};

pub fn expect_api_error<T: Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

pub fn parse_json_output(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

pub fn paths_equivalent(actual: impl AsRef<Path>, expected: impl AsRef<Path>) -> bool {
    normalize_path(actual.as_ref()) == normalize_path(expected.as_ref())
}

pub fn assert_path_eq(actual: impl AsRef<Path>, expected: impl AsRef<Path>) {
    let actual = normalize_path(actual.as_ref());
    let expected = normalize_path(expected.as_ref());
    assert_eq!(
        actual,
        expected,
        "path mismatch (expected {}): got {}",
        expected.display(),
        actual.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn normalize_path_resolves_relative_components() {
        assert_eq!(
            normalize_path(Path::new("a/./b/../c")),
            normalize_path(Path::new("a/c"))
        );
    }

    #[test]
    fn path_equivalence_handles_canonicalized_temp_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("file.txt");
        fs::write(&file, b"x").expect("write file");
        let text = file.to_string_lossy().into_owned();
        assert!(paths_equivalent(&text, &file));
        assert_path_eq(&text, &file);
    }
}
