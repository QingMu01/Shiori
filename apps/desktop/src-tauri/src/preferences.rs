//! Local desktop preferences stored in `<app_config_dir>/settings.json`.
//!
//! The store is deliberately small and private: it keeps UI view state such as
//! recent libraries and agent profiles, never credentials or tokens. Reads
//! degrade to defaults when the file is missing or corrupt; writes normalize
//! the document and replace it atomically.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use shiori_api::ApiError;

use crate::core::errors::internal_error;
use crate::fsutil::write_atomic;
use crate::timeutil::{now_unix_seconds, parse_rfc3339_seconds, unix_to_rfc3339};

pub(crate) const MAX_RECENT_LIBRARIES: usize = 8;
pub(crate) const MAX_AGENT_PROFILES: usize = 100;
const PREFERENCES_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub version: u32,
    pub last_library: Option<String>,
    pub last_runtime_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_workspace: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub active_library_by_workspace: BTreeMap<String, String>,
    pub recent_libraries: Vec<RecentLibrary>,
    pub agents: Vec<AgentProfile>,
    pub hints: BTreeMap<String, bool>,
    pub mcp_bin_override: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: PREFERENCES_VERSION,
            last_library: None,
            last_runtime_dir: None,
            last_workspace: None,
            active_library_by_workspace: BTreeMap::new(),
            recent_libraries: Vec::new(),
            agents: Vec::new(),
            hints: BTreeMap::new(),
            mcp_bin_override: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RecentLibrary {
    pub path: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_dir: Option<String>,
    pub last_opened_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AgentProfile {
    pub id: String,
    pub name: String,
    pub principal_id: String,
    pub client_preset: String,
    pub created_at: String,
    #[serde(default = "default_agent_transport")]
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

fn default_agent_transport() -> String {
    "stdio".to_string()
}

impl Preferences {
    /// Trims user-entered values, drops empty entries, sorts and caps recent
    /// libraries and caps agent profiles so the on-disk document is stable.
    pub(crate) fn normalized(mut self) -> Self {
        self.version = PREFERENCES_VERSION;
        self.last_library = trimmed_option(self.last_library.take());
        self.last_runtime_dir = trimmed_option(self.last_runtime_dir.take());
        self.last_workspace = trimmed_option(self.last_workspace.take());
        self.mcp_bin_override = trimmed_option(self.mcp_bin_override.take());
        let mut active_libraries = BTreeMap::new();
        for (workspace_id, library) in self.active_library_by_workspace {
            let workspace_id = workspace_id.trim();
            let library = library.trim();
            if !workspace_id.is_empty() && !library.is_empty() {
                active_libraries.insert(workspace_id.to_string(), library.to_string());
            }
        }
        self.active_library_by_workspace = active_libraries;

        let mut recent = Vec::new();
        for entry in self.recent_libraries {
            let path = entry.path.trim();
            if path.is_empty() {
                continue;
            }
            let name = trimmed(entry.name).unwrap_or_else(|| library_name_from_path(path));
            recent.push(RecentLibrary {
                path: path.to_string(),
                name,
                runtime_dir: trimmed_option(entry.runtime_dir),
                last_opened_at: entry.last_opened_at.trim().to_string(),
            });
        }
        recent.sort_by(|left, right| {
            let left_time = parse_rfc3339_seconds(&left.last_opened_at).unwrap_or(0);
            let right_time = parse_rfc3339_seconds(&right.last_opened_at).unwrap_or(0);
            right_time.cmp(&left_time)
        });
        let mut seen_paths = HashSet::new();
        let mut deduped_recent = Vec::new();
        for entry in recent {
            if !seen_paths.insert(entry.path.clone()) {
                continue;
            }
            deduped_recent.push(entry);
            if deduped_recent.len() >= MAX_RECENT_LIBRARIES {
                break;
            }
        }
        self.recent_libraries = deduped_recent;

        let mut seen_ids = HashSet::new();
        let mut agents = Vec::new();
        for agent in self.agents {
            let principal_id = agent.principal_id.trim();
            if principal_id.is_empty() {
                continue;
            }
            let id = trimmed(&agent.id).unwrap_or_else(|| principal_id.to_string());
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let name = trimmed(agent.name).unwrap_or_else(|| principal_id.to_string());
            let client_preset =
                trimmed(agent.client_preset).unwrap_or_else(|| "generic".to_string());
            let transport = if agent.transport.eq_ignore_ascii_case("http") {
                "http"
            } else {
                "stdio"
            };
            agents.push(AgentProfile {
                id,
                name,
                principal_id: principal_id.to_string(),
                client_preset,
                created_at: agent.created_at.trim().to_string(),
                transport: transport.to_string(),
                workspace_id: trimmed_option(agent.workspace_id),
            });
            if agents.len() >= MAX_AGENT_PROFILES {
                break;
            }
        }
        self.agents = agents;

        let mut hints = BTreeMap::new();
        for (key, value) in self.hints {
            let key = key.trim();
            if !key.is_empty() {
                hints.insert(key.to_string(), value);
            }
        }
        self.hints = hints;
        self
    }
}

/// Last path segment across Unix and Windows separators, mirroring the
/// frontend display helper without depending on the host path parser.
pub(crate) fn library_name_from_path(path: &str) -> String {
    let trimmed_path = path.trim();
    if trimmed_path.is_empty() {
        return "素材库".to_string();
    }
    let last = trimmed_path
        .split(['/', '\\'])
        .rfind(|part| !part.is_empty());
    match last {
        Some(part)
            if !(part.len() == 2
                && part.as_bytes()[0].is_ascii_alphabetic()
                && part.as_bytes()[1] == b':') =>
        {
            part.to_string()
        }
        _ => "素材库".to_string(),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PreferencesStore {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl PreferencesStore {
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn load(&self) -> Preferences {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.load_unlocked()
    }

    pub(crate) fn save(&self, preferences: &Preferences) -> Result<Preferences, ApiError> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.save_unlocked(preferences)
    }

    pub(crate) fn update<F>(&self, mutate: F) -> Result<Preferences, ApiError>
    where
        F: FnOnce(&mut Preferences),
    {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut current = self.load_unlocked();
        mutate(&mut current);
        self.save_unlocked(&current)
    }

    pub(crate) fn record_runtime(&self, runtime_dir: &str) -> Result<Preferences, ApiError> {
        let runtime = runtime_dir.trim();
        if runtime.is_empty() {
            return Ok(self.load());
        }
        self.update(|preferences| {
            preferences.last_runtime_dir = Some(runtime.to_string());
        })
    }

    pub(crate) fn record_library(
        &self,
        library_dir: &str,
        runtime_dir: &str,
    ) -> Result<Preferences, ApiError> {
        let library = library_dir.trim();
        if library.is_empty() {
            return self.record_runtime(runtime_dir);
        }
        let runtime = runtime_dir.trim();
        let opened_at = unix_to_rfc3339(now_unix_seconds());
        self.update(|preferences| {
            let name = library_name_from_path(library);
            let existing_runtime = preferences
                .recent_libraries
                .iter()
                .find(|entry| entry.path == library)
                .and_then(|entry| entry.runtime_dir.clone());
            preferences.last_library = Some(library.to_string());
            if !runtime.is_empty() {
                preferences.last_runtime_dir = Some(runtime.to_string());
            }
            preferences
                .recent_libraries
                .retain(|entry| entry.path != library);
            preferences.recent_libraries.insert(
                0,
                RecentLibrary {
                    path: library.to_string(),
                    name,
                    runtime_dir: (!runtime.is_empty())
                        .then_some(runtime.to_string())
                        .or(existing_runtime),
                    last_opened_at: opened_at,
                },
            );
        })
    }

    fn load_unlocked(&self) -> Preferences {
        let Ok(bytes) = fs::read(&self.path) else {
            return Preferences::default();
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Preferences::default();
        };
        parse_preferences_value(&value)
    }

    fn save_unlocked(&self, preferences: &Preferences) -> Result<Preferences, ApiError> {
        let normalized = preferences.clone().normalized();
        let mut encoded = serde_json::to_vec_pretty(&normalized).map_err(|error| {
            internal_error(
                "preferences_encode",
                format!("无法序列化本地偏好设置：{error}"),
            )
        })?;
        encoded.push(b'\n');
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                internal_error("preferences_io", format!("无法创建偏好设置目录：{error}"))
            })?;
        }
        write_atomic(&self.path, &encoded, true).map_err(|error| {
            internal_error("preferences_io", format!("保存本地偏好设置失败：{error}"))
        })?;
        Ok(normalized)
    }
}

fn parse_preferences_value(value: &Value) -> Preferences {
    let Some(map) = value.as_object() else {
        return Preferences::default();
    };
    let last_library = find_string(map, &["last_library", "lastLibrary"]);
    let last_runtime_dir = find_string(map, &["last_runtime_dir", "lastRuntimeDir"]);
    let mcp_bin_override = find_string(map, &["mcp_bin_override", "mcpBinOverride"]);
    let last_workspace = find_string(map, &["last_workspace", "lastWorkspace"]);
    let mut active_library_by_workspace = BTreeMap::new();
    if let Some(entries) = map
        .get("active_library_by_workspace")
        .or_else(|| map.get("activeLibraryByWorkspace"))
        .and_then(Value::as_object)
    {
        for (key, value) in entries {
            if let Some(library) = value.as_str() {
                active_library_by_workspace.insert(key.clone(), library.to_string());
            }
        }
    }
    let recent_libraries = map
        .get("recent_libraries")
        .or_else(|| map.get("recentLibraries"))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_recent_library).collect())
        .unwrap_or_default();
    let agents = map
        .get("agents")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_agent_profile).collect())
        .unwrap_or_default();
    let mut hints = BTreeMap::new();
    if let Some(hint_map) = map.get("hints").and_then(Value::as_object) {
        for (key, value) in hint_map {
            if let Some(enabled) = value.as_bool() {
                hints.insert(key.clone(), enabled);
            }
        }
    }
    Preferences {
        version: PREFERENCES_VERSION,
        last_library,
        last_runtime_dir,
        last_workspace,
        active_library_by_workspace,
        recent_libraries,
        agents,
        hints,
        mcp_bin_override,
    }
    .normalized()
}

fn parse_recent_library(value: &Value) -> Option<RecentLibrary> {
    let map = value.as_object()?;
    let path = find_string(map, &["path"])?;
    let name = find_string(map, &["name"]).unwrap_or_default();
    let runtime_dir = find_string(map, &["runtime_dir", "runtimeDir"]);
    let last_opened_at = find_string(map, &["last_opened_at", "lastOpenedAt"]).unwrap_or_default();
    Some(RecentLibrary {
        path,
        name,
        runtime_dir,
        last_opened_at,
    })
}

fn parse_agent_profile(value: &Value) -> Option<AgentProfile> {
    let map = value.as_object()?;
    let principal_id = find_string(map, &["principal_id", "principalId"])?;
    let id = find_string(map, &["id"]).unwrap_or_default();
    let name = find_string(map, &["name"]).unwrap_or_default();
    let client_preset = find_string(map, &["client_preset", "clientPreset"]).unwrap_or_default();
    let created_at = find_string(map, &["created_at", "createdAt"]).unwrap_or_default();
    let transport = find_string(map, &["transport"]).unwrap_or_else(default_agent_transport);
    let workspace_id = find_string(map, &["workspace_id", "workspaceId"]);
    Some(AgentProfile {
        id,
        name,
        principal_id,
        client_preset,
        created_at,
        transport,
        workspace_id,
    })
}

fn find_string(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| map.get(*key).and_then(Value::as_str))
        .map(str::to_string)
}

fn trimmed(value: impl AsRef<str>) -> Option<String> {
    let value = value.as_ref().trim();
    (!value.is_empty()).then_some(value.to_string())
}

fn trimmed_option(value: Option<String>) -> Option<String> {
    value.and_then(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::TempDir;

    fn recent(path: &str, time: &str, name: &str) -> RecentLibrary {
        RecentLibrary {
            path: path.to_string(),
            name: name.to_string(),
            runtime_dir: None,
            last_opened_at: time.to_string(),
        }
    }

    fn profile(id: &str, principal_id: &str) -> AgentProfile {
        AgentProfile {
            id: id.to_string(),
            name: format!("name-{id}"),
            principal_id: principal_id.to_string(),
            client_preset: "dsh".to_string(),
            created_at: "2026-12-01T00:00:00Z".to_string(),
            transport: "stdio".to_string(),
            workspace_id: None,
        }
    }

    #[test]
    fn missing_or_corrupt_preferences_fall_back_to_defaults() {
        let dir = TempDir::new("prefs-corrupt");
        let store = PreferencesStore::new(dir.path().join("config/settings.json"));
        assert_eq!(store.load(), Preferences::default());

        let path = store.path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"{not json").unwrap();
        assert_eq!(store.load(), Preferences::default());

        fs::write(path, b"[]").unwrap();
        assert_eq!(store.load(), Preferences::default());

        fs::write(
            path,
            b"{\"recent_libraries\":\"bad\",\"hints\":{\"seen\":true,\"bad\":1}}",
        )
        .unwrap();
        let loaded = store.load();
        assert!(loaded.recent_libraries.is_empty());
        assert_eq!(loaded.hints.get("seen"), Some(&true));
        assert!(!loaded.hints.contains_key("bad"));
    }

    #[test]
    fn preferences_roundtrip_normalizes_and_preserves_fields() {
        let dir = TempDir::new("prefs-roundtrip");
        let store = PreferencesStore::new(dir.path().join("nested/config/settings.json"));
        let mut hints = BTreeMap::new();
        hints.insert("connect-ai".to_string(), true);
        let input = Preferences {
            version: 0,
            last_library: Some("  /libs/demo  ".to_string()),
            last_runtime_dir: Some(" /run/demo ".to_string()),
            last_workspace: Some("  ws-demo  ".to_string()),
            active_library_by_workspace: BTreeMap::from([
                (" ws-demo ".to_string(), " main ".to_string()),
                ("   ".to_string(), "dropped".to_string()),
            ]),
            recent_libraries: vec![recent(" /libs/demo ", "2026-12-20T10:00:00Z", " demo ")],
            agents: vec![AgentProfile {
                workspace_id: Some(" ws-demo ".to_string()),
                ..profile("agent-helper", "agent-helper")
            }],
            hints,
            mcp_bin_override: Some(" /opt/shiori-mcp ".to_string()),
        };
        let saved = store.save(&input).unwrap();
        assert_eq!(saved.version, 2);
        assert_eq!(saved.last_library.as_deref(), Some("/libs/demo"));
        assert_eq!(saved.mcp_bin_override.as_deref(), Some("/opt/shiori-mcp"));
        assert_eq!(saved.last_workspace.as_deref(), Some("ws-demo"));
        assert_eq!(
            saved
                .active_library_by_workspace
                .get("ws-demo")
                .map(String::as_str),
            Some("main")
        );
        assert_eq!(saved.agents[0].workspace_id.as_deref(), Some("ws-demo"));
        let loaded = store.load();
        assert_eq!(loaded, saved);
        let raw: Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        assert_eq!(raw["version"], 2);
        assert_eq!(raw["agents"][0]["principal_id"], "agent-helper");
        assert_eq!(raw["agents"][0]["workspace_id"], "ws-demo");
        assert_eq!(raw["last_workspace"], "ws-demo");
        assert_eq!(raw["hints"]["connect-ai"], true);
    }

    #[test]
    fn recent_libraries_sort_dedupe_and_cap_at_eight() {
        let dir = TempDir::new("prefs-recent");
        let store = PreferencesStore::new(dir.path().join("settings.json"));
        let mut entries = Vec::new();
        for index in 0..10 {
            entries.push(recent(
                &format!("/libs/{index}"),
                &format!("2026-12-{:02}T00:00:00Z", index + 1),
                "",
            ));
        }
        entries.push(recent("/libs/5", "2026-12-30T00:00:00Z", "最新名称"));
        entries.push(recent("   ", "2026-12-31T00:00:00Z", "empty"));
        let saved = store
            .save(&Preferences {
                recent_libraries: entries,
                ..Preferences::default()
            })
            .unwrap();
        assert_eq!(saved.recent_libraries.len(), MAX_RECENT_LIBRARIES);
        assert_eq!(saved.recent_libraries[0].path, "/libs/5");
        assert_eq!(saved.recent_libraries[0].name, "最新名称");
        assert_eq!(saved.recent_libraries[1].name, "9");
        let unique: HashSet<&str> = saved
            .recent_libraries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(unique.len(), MAX_RECENT_LIBRARIES);
        let raw: Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        assert!(raw["recent_libraries"][0].get("runtime_dir").is_none());
    }

    #[test]
    fn agent_profiles_trim_dedupe_and_cap_at_hundred() {
        let mut agents = Vec::new();
        for index in 0..120 {
            agents.push(profile(
                &format!("agent-{index}"),
                &format!("principal-{index}"),
            ));
        }
        agents.push(AgentProfile {
            id: "agent-0".to_string(),
            name: "duplicate".to_string(),
            principal_id: "other".to_string(),
            client_preset: String::new(),
            created_at: " t ".to_string(),
            transport: "stdio".to_string(),
            workspace_id: None,
        });
        agents.push(AgentProfile {
            id: "broken".to_string(),
            name: "no principal".to_string(),
            principal_id: "   ".to_string(),
            client_preset: "generic".to_string(),
            created_at: String::new(),
            transport: "stdio".to_string(),
            workspace_id: None,
        });
        let normalized = Preferences {
            agents,
            ..Preferences::default()
        }
        .normalized();
        assert_eq!(normalized.agents.len(), MAX_AGENT_PROFILES);
        assert_eq!(normalized.agents[0].name, "name-agent-0");
        assert_eq!(normalized.agents[0].principal_id, "principal-0");
        assert_eq!(normalized.agents.len(), MAX_AGENT_PROFILES);

        let sparse = Preferences {
            agents: vec![AgentProfile {
                id: " ".to_string(),
                name: " ".to_string(),
                principal_id: " p ".to_string(),
                client_preset: " ".to_string(),
                created_at: " ta ".to_string(),
                transport: "http".to_string(),
                workspace_id: Some("  ".to_string()),
            }],
            ..Preferences::default()
        }
        .normalized();
        assert_eq!(sparse.agents.len(), 1);
        assert_eq!(sparse.agents[0].id, "p");
        assert_eq!(sparse.agents[0].name, "p");
        assert_eq!(sparse.agents[0].client_preset, "generic");
        assert_eq!(sparse.agents[0].created_at, "ta");
        assert_eq!(sparse.agents[0].transport, "http");
        assert_eq!(sparse.agents[0].workspace_id, None);
    }

    #[test]
    fn atomic_overwrite_leaves_only_the_settings_file() {
        let dir = TempDir::new("prefs-atomic");
        let store = PreferencesStore::new(dir.path().join("settings.json"));
        store
            .save(&Preferences {
                last_library: Some("/libs/first".to_string()),
                ..Preferences::default()
            })
            .unwrap();
        store
            .save(&Preferences {
                last_library: Some("/libs/second".to_string()),
                ..Preferences::default()
            })
            .unwrap();
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["settings.json".to_string()]);
        assert_eq!(store.load().last_library.as_deref(), Some("/libs/second"));
    }

    #[test]
    fn recording_library_updates_last_values_and_recent_entries() {
        let dir = TempDir::new("prefs-record");
        let store = PreferencesStore::new(dir.path().join("settings.json"));
        let first = store.record_library("/libs/demo", "/run/demo").unwrap();
        assert_eq!(first.last_library.as_deref(), Some("/libs/demo"));
        assert_eq!(first.last_runtime_dir.as_deref(), Some("/run/demo"));
        assert_eq!(first.recent_libraries.len(), 1);
        assert_eq!(first.recent_libraries[0].name, "demo");
        assert_eq!(
            first.recent_libraries[0].runtime_dir.as_deref(),
            Some("/run/demo")
        );
        assert!(!first.recent_libraries[0].last_opened_at.is_empty());
        assert!(parse_rfc3339_seconds(&first.recent_libraries[0].last_opened_at).is_some());

        let second = store.record_library("/libs/other", "/run/other").unwrap();
        assert_eq!(second.recent_libraries.len(), 2);
        assert_eq!(second.recent_libraries[0].path, "/libs/other");
        assert_eq!(second.last_runtime_dir.as_deref(), Some("/run/other"));

        let again = store.record_library("/libs/demo", "/run/demo2").unwrap();
        assert_eq!(again.recent_libraries.len(), 2);
        assert_eq!(again.recent_libraries[0].path, "/libs/demo");
        assert_eq!(again.recent_libraries[0].name, "demo");
        assert_eq!(
            again.recent_libraries[0].runtime_dir.as_deref(),
            Some("/run/demo2")
        );
        assert_eq!(again.last_runtime_dir.as_deref(), Some("/run/demo2"));

        let runtime_only = store.record_runtime("/run/only").unwrap();
        assert_eq!(runtime_only.last_library.as_deref(), Some("/libs/demo"));
        assert_eq!(runtime_only.last_runtime_dir.as_deref(), Some("/run/only"));
    }

    #[test]
    fn library_names_match_frontend_rules() {
        assert_eq!(library_name_from_path("/home/me/Shiori/library"), "library");
        assert_eq!(
            library_name_from_path("/home/me/Shiori/library/"),
            "library"
        );
        assert_eq!(library_name_from_path("C:\\Users\\me\\素材库\\"), "素材库");
        assert_eq!(library_name_from_path("D:/art/./packs//"), "packs");
        assert_eq!(library_name_from_path("/"), "素材库");
        assert_eq!(library_name_from_path("C:\\"), "素材库");
        assert_eq!(library_name_from_path("   "), "素材库");
    }

    #[test]
    fn v1_preferences_migrate_to_v2_preserving_fields() {
        let dir = TempDir::new("prefs-migrate");
        let store = PreferencesStore::new(dir.path().join("settings.json"));
        let v1 = serde_json::json!({
            "version": 1,
            "last_library": "/libs/legacy",
            "last_runtime_dir": "/run/legacy",
            "recent_libraries": [{
                "path": "/libs/legacy",
                "name": "legacy",
                "runtime_dir": "/run/legacy",
                "last_opened_at": "2026-12-20T10:00:00Z"
            }],
            "agents": [{
                "id": "agent-legacy",
                "name": "Legacy Agent",
                "principal_id": "agent-legacy",
                "client_preset": "generic",
                "created_at": "2026-12-01T00:00:00Z",
                "transport": "stdio"
            }],
            "hints": {"welcome": true},
            "mcp_bin_override": "/opt/shiori-mcp"
        });
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), serde_json::to_vec(&v1).unwrap()).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.version, 2);
        assert_eq!(loaded.last_library.as_deref(), Some("/libs/legacy"));
        assert_eq!(loaded.last_runtime_dir.as_deref(), Some("/run/legacy"));
        assert_eq!(loaded.last_workspace, None);
        assert!(loaded.active_library_by_workspace.is_empty());
        assert_eq!(loaded.recent_libraries.len(), 1);
        assert_eq!(loaded.recent_libraries[0].name, "legacy");
        assert_eq!(loaded.agents.len(), 1);
        assert_eq!(loaded.agents[0].principal_id, "agent-legacy");
        assert_eq!(loaded.agents[0].workspace_id, None);
        assert_eq!(loaded.hints.get("welcome"), Some(&true));
        assert_eq!(loaded.mcp_bin_override.as_deref(), Some("/opt/shiori-mcp"));
        let saved = store.save(&loaded).unwrap();
        assert_eq!(saved.version, 2);
        let raw: Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        assert_eq!(raw["version"], 2);
        assert!(raw["agents"][0].get("workspace_id").is_none());
        assert!(raw.get("last_workspace").is_none());
    }

    #[test]
    fn v2_workspace_fields_parse_camel_case_and_drop_empty_values() {
        let loaded = parse_preferences_value(&serde_json::json!({
            "lastWorkspace": "  ws-1 ",
            "activeLibraryByWorkspace": {" ws-1": " main ", "ws-2": " ", " ": "x"},
            "agents": [{
                "id": "a1",
                "principal_id": "p1",
                "workspaceId": " ws-1 "
            }]
        }));
        assert_eq!(loaded.version, 2);
        assert_eq!(loaded.last_workspace.as_deref(), Some("ws-1"));
        assert_eq!(
            loaded
                .active_library_by_workspace
                .get("ws-1")
                .map(String::as_str),
            Some("main")
        );
        assert!(!loaded.active_library_by_workspace.contains_key("ws-2"));
        assert_eq!(loaded.agents[0].workspace_id.as_deref(), Some("ws-1"));
    }

    #[cfg(unix)]
    #[test]
    fn preferences_file_is_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("prefs-perms");
        let store = PreferencesStore::new(dir.path().join("settings.json"));
        store.save(&Preferences::default()).unwrap();
        let mode = fs::metadata(store.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
