use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static TOOL_CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();

pub fn which_tool(name: &str) -> bool {
    let cache = TOOL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock()
        && let Some(found) = map.get(name)
    {
        return *found;
    }
    let found = find_in_path(name);
    if let Ok(mut map) = cache.lock() {
        map.insert(name.to_string(), found);
    }
    found
}

fn find_in_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let candidates = tool_candidates(
        name,
        cfg!(windows),
        std::env::var("PATHEXT").ok().as_deref(),
    );
    std::env::split_paths(&path).any(|dir| {
        candidates
            .iter()
            .any(|candidate| is_executable(&dir.join(candidate)))
    })
}

fn tool_candidates(name: &str, windows: bool, pathext: Option<&str>) -> Vec<String> {
    let mut candidates = vec![name.to_string()];
    if windows && !name.contains('.') {
        let extensions = pathext.unwrap_or(".COM;.EXE;.BAT;.CMD");
        for extension in extensions.split(';').filter(|ext| !ext.is_empty()) {
            let extension = if extension.starts_with('.') {
                extension.to_string()
            } else {
                format!(".{extension}")
            };
            let candidate = format!("{name}{extension}");
            if !candidates
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&candidate))
            {
                candidates.push(candidate);
            }
        }
    }
    candidates
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    metadata.is_file() && has_execute_bit(&metadata)
}

#[cfg(unix)]
fn has_execute_bit(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn has_execute_bit(_metadata: &std::fs::Metadata) -> bool {
    true
}

fn env_flag(key: &str) -> bool {
    std::env::var(key).ok().as_deref() == Some("1")
}

fn must_require(tool: &str) -> bool {
    env_flag("SHIORI_REQUIRE_EXTERNAL_TOOLS")
        || (matches!(tool, "ffmpeg" | "ffprobe") && env_flag("SHIORI_REQUIRE_FFMPEG_TESTS"))
}

/// Returns `true` when the tool is available. In strict CI jobs a missing tool
/// panics; otherwise a stable skip marker is printed for aggregation.
pub fn require_tool_or_skip(tool: &str, context: &str) -> bool {
    if which_tool(tool) {
        return true;
    }
    if must_require(tool) {
        panic!("required external tool `{tool}` is unavailable: {context}");
    }
    eprintln!("SHIORI_TEST_SKIP reason=external_tool_unavailable tool={tool} context={context}");
    false
}

pub fn require_tools_or_skip(tools: &[&str], context: &str) -> bool {
    let available = tools.iter().all(|tool| which_tool(tool));
    if available {
        return true;
    }
    if tools.iter().any(|tool| must_require(tool)) {
        panic!("required external tools {tools:?} are unavailable: {context}");
    }
    let missing: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|tool| !which_tool(tool))
        .collect();
    eprintln!(
        "SHIORI_TEST_SKIP reason=external_tools_unavailable tools={} context={context}",
        missing.join(",")
    );
    false
}

pub fn require_ffmpeg_or_skip(context: &str) -> bool {
    if which_tool("ffmpeg") && which_tool("ffprobe") {
        return true;
    }
    if env_flag("SHIORI_REQUIRE_FFMPEG_TESTS") && !env_flag("SHIORI_REQUIRE_EXTERNAL_TOOLS") {
        panic!("SHIORI_REQUIRE_FFMPEG_TESTS=1 but ffmpeg/ffprobe are unavailable: {context}");
    }
    if env_flag("SHIORI_REQUIRE_EXTERNAL_TOOLS") {
        panic!("required external tools ffmpeg/ffprobe are unavailable: {context}");
    }
    eprintln!("SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context={context}");
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_include_windows_executable_extensions() {
        let candidates = tool_candidates("ffmpeg", true, Some(".COM;.EXE"));
        assert!(candidates.contains(&"ffmpeg".to_string()));
        assert!(candidates.contains(&"ffmpeg.EXE".to_string()));
        assert!(candidates.contains(&"ffmpeg.COM".to_string()));
    }

    #[test]
    fn candidates_keep_explicit_extension_on_windows() {
        let candidates = tool_candidates("pdftotext.exe", true, Some(".EXE"));
        assert_eq!(candidates, vec!["pdftotext.exe"]);
    }

    #[test]
    fn candidates_on_unix_only_use_given_name() {
        assert_eq!(
            tool_candidates("unzip", false, None),
            vec!["unzip".to_string()]
        );
    }
}
