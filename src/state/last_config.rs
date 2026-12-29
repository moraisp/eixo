//! Last-used interactive configuration (harness, model, traits, team mode).
//!
//! Stored separately from `settings.json` in `default_data_dir()` so updating it on normal
//! session activity never dirties user-edited settings or triggers settings file watchers.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bridge::client::default_data_dir;
use crate::bridge::protocol::OrchestratorConfig;
use crate::state::app::is_placeholder_model;
use crate::state::files::{read_if_exists, write_atomic};

/// Persisted state restored when bare `eixo` starts interactively with no explicit harness.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastConfig {
    pub driver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator: Option<OrchestratorConfig>,
    #[serde(default)]
    pub team_on: bool,
}

#[cfg(test)]
std::thread_local! {
    static TEST_LAST_CONFIG_PATH: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub struct TestPathGuard(Option<PathBuf>);

#[cfg(test)]
impl Drop for TestPathGuard {
    fn drop(&mut self) {
        TEST_LAST_CONFIG_PATH.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

impl LastConfig {
    pub fn path() -> PathBuf {
        #[cfg(test)]
        if let Some(path) = TEST_LAST_CONFIG_PATH.with(|slot| slot.borrow().clone()) {
            return path;
        }
        default_data_dir().join("last_config.json")
    }

    #[cfg(test)]
    pub fn override_path_for_test(path: PathBuf) -> TestPathGuard {
        let prev = TEST_LAST_CONFIG_PATH.with(|slot| slot.borrow_mut().replace(path));
        TestPathGuard(prev)
    }

    pub fn normalized(mut self) -> Option<Self> {
        self.driver = self.driver.trim().to_string();
        if self.driver.is_empty() {
            return None;
        }
        self.acp_agent_id = self
            .acp_agent_id
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if self.driver != "acpRegistry" {
            self.acp_agent_id = None;
        }
        self.model = self
            .model
            .map(|m| m.trim().to_string())
            .filter(|m| !is_placeholder_model(m));
        self.effort = self
            .effort
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty());
        self.speed = self.speed.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("off")
                || trimmed.eq_ignore_ascii_case("normal")
                || trimmed.eq_ignore_ascii_case("default")
            {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        self.orchestrator = self.orchestrator.and_then(|mut o| {
            o.planner_model = o
                .planner_model
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            o.planner_effort = o
                .planner_effort
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            o.executor_model = o
                .executor_model
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            o.executor_effort = o
                .executor_effort
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            (o.planner_model.is_some()
                || o.planner_effort.is_some()
                || o.executor_model.is_some()
                || o.executor_effort.is_some())
            .then_some(o)
        });
        if self.model.is_none() {
            self.effort = None;
            self.speed = None;
            self.orchestrator = None;
        }
        Some(self)
    }

    pub fn load() -> Option<Self> {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let bytes = read_if_exists(path).ok().flatten()?;
        let parsed: Self = serde_json::from_slice(&bytes).ok()?;
        parsed.normalized()
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let Some(clean) = self.clone().normalized() else {
            return Err("cannot save LastConfig with empty driver".into());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let mut bytes = serde_json::to_vec_pretty(&clean).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        write_atomic(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_normalizes_last_config() {
        let dir = default_data_dir().join("last-config-test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("last_config.json");

        let cfg = LastConfig {
            driver: " codex ".into(),
            acp_agent_id: Some("ignored".into()),
            model: Some(" gpt-6-luna ".into()),
            effort: Some(" high ".into()),
            speed: Some("fast".into()),
            orchestrator: None,
            team_on: true,
        };
        cfg.save_to(&path).unwrap();
        let loaded = LastConfig::load_from(&path).expect("loaded");
        assert_eq!(loaded.driver, "codex");
        assert_eq!(loaded.acp_agent_id, None);
        assert_eq!(loaded.model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(loaded.effort.as_deref(), Some("high"));
        assert_eq!(loaded.speed.as_deref(), Some("fast"));
        assert!(loaded.team_on);

        // Placeholder model and default speed are stripped cleanly.
        let placeholder = LastConfig {
            driver: "claudeAgent".into(),
            acp_agent_id: None,
            model: Some("default".into()),
            effort: Some("low".into()),
            speed: Some("normal".into()),
            orchestrator: None,
            team_on: false,
        };
        placeholder.save_to(&path).unwrap();
        let loaded = LastConfig::load_from(&path).expect("loaded placeholder");
        assert_eq!(loaded.model, None);
        assert_eq!(loaded.effort, None);
        assert_eq!(loaded.speed, None);
        assert!(!loaded.team_on);

        // ACP agent id is kept for acpRegistry.
        let acp = LastConfig {
            driver: "acpRegistry".into(),
            acp_agent_id: Some("goose".into()),
            model: Some("goose-pro".into()),
            effort: None,
            speed: None,
            orchestrator: None,
            team_on: false,
        };
        acp.save_to(&path).unwrap();
        let loaded = LastConfig::load_from(&path).expect("loaded acp");
        assert_eq!(loaded.acp_agent_id.as_deref(), Some("goose"));

        // Corrupt JSON and empty driver return None / error.
        fs::write(&path, b"{not json").unwrap();
        assert_eq!(LastConfig::load_from(&path), None);
        assert!(LastConfig::default().save_to(&path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
