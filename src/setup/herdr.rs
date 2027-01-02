//! Herdr multiplexer setup: installs `herdr-hook.py`, configures eixo's hook settings,
//! installs the `eixo_viewer` modal mod into Herdr's app home, and adds an `eixo` launcher
//! entry to Herdr's `programs.json` dropdown.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value};

use crate::bridge::client::default_config_dir;
use crate::posix_shell_quote;
use crate::setup::{find_executable, install_file, SetupReport};
use crate::state::files::{back_up, read_if_exists, write_atomic};
use crate::state::settings::Settings;

const HERDR_HOOK_PY: &str = include_str!("../../assets/setup/herdr/herdr-hook.py");
const EIXO_VIEWER_MOD_JSON: &str = include_str!("../../assets/setup/herdr/eixo_viewer/mod.json");
const EIXO_VIEWER_MAIN_JS: &str = include_str!("../../assets/setup/herdr/eixo_viewer/main.js");
const EIXO_VIEWER_FETCH_PY: &str = include_str!("../../assets/setup/herdr/eixo_viewer/fetch.py");

const HOOK_FILENAME: &str = "herdr-hook.py";
const VIEWER_MOD_NAME: &str = "eixo_viewer";
const PROGRAMS_FILENAME: &str = "programs.json";
const EIXO_PROGRAM_KEY: &str = "eixo";
const EIXO_PROGRAM_ICON: &str = "icons/agent.svg";

#[derive(Debug, Clone)]
pub struct HerdrPaths {
    pub config_dir: PathBuf,
    pub herdr_app_home: PathBuf,
}

impl HerdrPaths {
    pub fn detect() -> Result<Self, String> {
        let config_dir = default_config_dir();
        let herdr_app_home = default_herdr_app_home()?;
        Ok(Self {
            config_dir,
            herdr_app_home,
        })
    }

    pub fn hook_path(&self) -> PathBuf {
        self.config_dir.join("hooks").join(HOOK_FILENAME)
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn viewer_mod_dir(&self) -> PathBuf {
        self.herdr_app_home.join("mods").join(VIEWER_MOD_NAME)
    }

    pub fn programs_path(&self) -> PathBuf {
        self.herdr_app_home.join(PROGRAMS_FILENAME)
    }
}

/// Resolves Herdr's app home: `$HERDR_APP_HOME`, or `~/.config/herdr-app` (on both Linux and macOS).
pub fn default_herdr_app_home() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os("HERDR_APP_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(explicit));
    }
    dirs::home_dir()
        .map(|home| home.join(".config").join("herdr-app"))
        .ok_or_else(|| "cannot determine home directory for ~/.config/herdr-app".to_string())
}

pub fn run() -> Result<SetupReport, String> {
    let paths = HerdrPaths::detect()?;
    setup_herdr(&paths, true)
}

pub fn setup_herdr(paths: &HerdrPaths, run_checks: bool) -> Result<SetupReport, String> {
    let mut report = SetupReport::new("herdr");

    let config_existed = paths.config_dir.exists();
    fs::create_dir_all(&paths.config_dir)
        .map_err(|e| format!("create {}: {e}", paths.config_dir.display()))?;
    if !config_existed {
        let _ = fs::set_permissions(&paths.config_dir, fs::Permissions::from_mode(0o700));
    }

    // 1. Install herdr-hook.py
    let hook_path = paths.hook_path();
    install_file(&hook_path, HERDR_HOOK_PY.as_bytes(), 0o755)?;
    report.line(format!("hook     {}", hook_path.display()));

    // 2. Wire hooks into settings.json while preserving every unrelated setting
    let settings_path = paths.settings_path();
    let (mut settings, load_warn) = Settings::load_from(&settings_path);
    if let Some(warn) = load_warn {
        report.warn(warn);
    }
    let before = settings.clone();
    let quoted_hook = posix_shell_quote(&hook_path.to_string_lossy());
    settings.background_task_hook = format!("{quoted_hook} bg {{action}}");
    settings.background_task_hook_auto = true;
    settings.subagent_hook = format!("{quoted_hook} subagent {{action}}");
    settings.subagent_hook_auto = true;
    settings.open_hook = format!("{quoted_hook} open");
    for (name, old, new) in [
        (
            "background_task_hook",
            &before.background_task_hook,
            &settings.background_task_hook,
        ),
        (
            "subagent_hook",
            &before.subagent_hook,
            &settings.subagent_hook,
        ),
        ("open_hook", &before.open_hook, &settings.open_hook),
    ] {
        if !old.is_empty() && old != new {
            report.warn(format!("{name} was replaced, before it was: {old}"));
        }
    }
    settings.save_to(&settings_path, &before)?;
    report.line(format!(
        "settings {} (background_task_hook + auto, subagent_hook + auto, open_hook)",
        settings_path.display()
    ));

    // 3. Install eixo_viewer Herdr modal mod
    report.line("         type /reload in windows of eixo that are open already");

    let viewer_dir = paths.viewer_mod_dir();
    install_file(
        &viewer_dir.join("mod.json"),
        EIXO_VIEWER_MOD_JSON.as_bytes(),
        0o644,
    )?;
    install_file(
        &viewer_dir.join("main.js"),
        EIXO_VIEWER_MAIN_JS.as_bytes(),
        0o644,
    )?;
    install_file(
        &viewer_dir.join("fetch.py"),
        EIXO_VIEWER_FETCH_PY.as_bytes(),
        0o755,
    )?;
    report.line(format!(
        "modal    {} (mod.json, main.js, fetch.py)",
        viewer_dir.display()
    ));

    // 4. Add an eixo launcher entry to Herdr's programs.json dropdown while preserving user entries
    ensure_herdr_program_entry(&paths.programs_path(), &mut report)?;

    // 5. Verify runtime prerequisites and validate the installed mod when herdr-app is present
    if run_checks {
        if find_executable("python3").is_none() {
            report.warn("python3 not found on PATH; herdr hooks and eixo_viewer require python3");
        }
        if find_executable("hc").is_none() {
            report.warn("hc (herdr-core) not found on PATH");
        }
        if let Some(herdr_app) = find_executable("herdr-app") {
            verify_herdr_mod(&herdr_app, &paths.herdr_app_home, &viewer_dir, &mut report);
        } else {
            report.line("check    skipped (herdr-app not found on PATH; mod files installed)");
        }
    }

    Ok(report)
}

fn default_eixo_program_entry() -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("name".to_string(), Value::String("eixo".to_string()));
    entry.insert(
        "icon".to_string(),
        Value::String(EIXO_PROGRAM_ICON.to_string()),
    );
    entry.insert("tint".to_string(), Value::Bool(true));
    entry.insert(
        "run".to_string(),
        Value::Array(vec![Value::String("eixo".to_string())]),
    );
    entry
}

fn is_non_empty_string(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn is_valid_run_argv(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty() && arr.iter().all(|item| item.is_string()))
}

fn ensure_herdr_program_entry(path: &Path, report: &mut SetupReport) -> Result<(), String> {
    let existing_bytes = read_if_exists(path)?;
    let existed = existing_bytes.is_some();
    let mut root = match existing_bytes {
        None => Map::new(),
        Some(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(obj)) => obj,
            Ok(_) => {
                let backup = back_up(path);
                report.warn(format!(
                    "programs.json was not a JSON object; backed up to {} and reinitialized",
                    backup.display()
                ));
                Map::new()
            }
            Err(e) => {
                let backup = back_up(path);
                report.warn(format!(
                    "programs.json could not be parsed ({e}); backed up to {} and reinitialized",
                    backup.display()
                ));
                Map::new()
            }
        },
    };

    let programs_valid = matches!(root.get("programs"), None | Some(Value::Object(_)));
    if !programs_valid {
        let backup = back_up(path);
        report.warn(format!(
            "programs.json had a non-object \"programs\" field; backed up to {} and replaced it",
            backup.display()
        ));
        root.insert("programs".to_string(), Value::Object(Map::new()));
    }

    let programs = root
        .entry("programs".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .expect("programs field ensured to be an object");

    let action = match programs.get_mut(EIXO_PROGRAM_KEY) {
        None => {
            programs.insert(
                EIXO_PROGRAM_KEY.to_string(),
                Value::Object(default_eixo_program_entry()),
            );
            "added eixo launcher entry"
        }
        Some(Value::Object(entry)) => {
            let mut changed = false;
            if !is_non_empty_string(entry.get("name")) {
                entry.insert("name".to_string(), Value::String("eixo".to_string()));
                changed = true;
            }
            if !is_non_empty_string(entry.get("icon")) {
                entry.insert(
                    "icon".to_string(),
                    Value::String(EIXO_PROGRAM_ICON.to_string()),
                );
                if !entry.contains_key("tint") {
                    entry.insert("tint".to_string(), Value::Bool(true));
                }
                changed = true;
            }
            if !is_valid_run_argv(entry.get("run")) {
                if let Some(old) = entry.get("run") {
                    report.warn(format!(
                        "programs.json eixo.run was replaced, before it was: {old}"
                    ));
                }
                entry.insert(
                    "run".to_string(),
                    Value::Array(vec![Value::String("eixo".to_string())]),
                );
                changed = true;
            }
            if changed {
                "updated eixo launcher entry"
            } else {
                "eixo entry already present"
            }
        }
        Some(other) => {
            report.warn(format!(
                "programs.json eixo entry was replaced, before it was: {other}"
            ));
            *other = Value::Object(default_eixo_program_entry());
            "updated eixo launcher entry"
        }
    };

    if action != "eixo entry already present" {
        let mut encoded = serde_json::to_vec_pretty(&Value::Object(root))
            .map_err(|e| format!("serialize {}: {e}", path.display()))?;
        encoded.push(b'\n');
        if existed {
            write_atomic(path, &encoded)?;
        } else {
            install_file(path, &encoded, 0o644)?;
        }
    }

    report.line(format!("programs {} ({action})", path.display()));
    Ok(())
}

fn verify_herdr_mod(
    herdr_app: &Path,
    herdr_app_home: &Path,
    viewer_dir: &Path,
    report: &mut SetupReport,
) {
    match Command::new(herdr_app)
        .arg("check")
        .arg(viewer_dir)
        .env("HERDR_APP_HOME", herdr_app_home)
        .output()
    {
        Ok(out) if out.status.success() => {
            report.line("check    herdr-app check passed for eixo_viewer");
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            report.warn(format!(
                "herdr-app check failed ({}): {}",
                out.status,
                if detail.is_empty() {
                    "no error output"
                } else {
                    &detail
                }
            ));
        }
        Err(e) => {
            report.warn(format!("could not run herdr-app check: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn fresh_temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("eixo-setup-herdr-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn setup_herdr_installs_hooks_viewer_and_preserves_existing_settings() {
        let root = fresh_temp_dir("full");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };

        // Pre-populate unrelated settings to ensure they survive untouched.
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.settings_path(),
            r#"{
  "default_permission_mode": "bypass",
  "mouse_scroll_lines": 7,
  "shortcuts": { "/resume": "Ctrl+S" }
}
"#,
        )
        .unwrap();

        let report = setup_herdr(&paths, false).unwrap();
        assert_eq!(report.target, "herdr");
        assert!(report.warnings.is_empty());

        // Hook script installed and executable
        let hook = paths.hook_path();
        assert!(hook.is_file());
        assert_eq!(mode(&hook), 0o755);
        let hook_src = fs::read_to_string(&hook).unwrap();
        assert!(hook_src.contains("VIEWER_MOD = \"eixo_viewer\""));
        assert!(hook_src.contains("OPEN_LABEL = \"eixo.open\""));
        assert!(!hook_src.contains("syw"));

        // Settings updated with hooks while preserving prior keys
        let (loaded, warn) = Settings::load_from(&paths.settings_path());
        assert!(warn.is_none(), "unexpected settings warning: {warn:?}");
        assert_eq!(loaded.default_permission_mode, "bypass");
        assert_eq!(loaded.mouse_scroll_lines, 7);
        assert_eq!(
            loaded.shortcuts.get("/resume").map(String::as_str),
            Some("Ctrl+S")
        );
        let hook_str = hook.to_string_lossy();
        assert_eq!(
            loaded.background_task_hook,
            format!("{hook_str} bg {{action}}")
        );
        assert!(loaded.background_task_hook_auto);
        assert_eq!(
            loaded.subagent_hook,
            format!("{hook_str} subagent {{action}}")
        );
        assert!(loaded.subagent_hook_auto);
        assert_eq!(loaded.open_hook, format!("{hook_str} open"));

        // eixo_viewer mod installed with proper modes and valid mod.json
        let mod_dir = paths.viewer_mod_dir();
        assert_eq!(mode(&mod_dir.join("mod.json")), 0o644);
        assert_eq!(mode(&mod_dir.join("main.js")), 0o644);
        assert_eq!(mode(&mod_dir.join("fetch.py")), 0o755);

        let mod_json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(mod_dir.join("mod.json")).unwrap()).unwrap();
        assert_eq!(mod_json["place"], "none");
        assert_eq!(mod_json["overlay"]["kind"], "dialog");

        let main_js = fs::read_to_string(mod_dir.join("main.js")).unwrap();
        assert!(main_js.contains("/mods/eixo_viewer/fetch.py"));
        assert!(main_js.contains("OPEN_LABEL = \"eixo.open\""));
        assert!(!main_js.contains("syw"));

        let fetch_py = fs::read_to_string(mod_dir.join("fetch.py")).unwrap();
        assert!(fetch_py.contains("Path(\"data/eixo_viewer\")"));
        assert!(!fetch_py.contains("syw"));

        // programs.json created with eixo dropdown entry (no harness flag)
        let programs_path = paths.programs_path();
        assert_eq!(mode(&programs_path), 0o644);
        let programs: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&programs_path).unwrap()).unwrap();
        assert_eq!(programs["programs"]["eixo"]["name"], "eixo");
        assert_eq!(programs["programs"]["eixo"]["icon"], "icons/agent.svg");
        assert_eq!(programs["programs"]["eixo"]["tint"], true);
        assert_eq!(
            programs["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );

        // Idempotent second run succeeds cleanly without rewriting programs.json
        let raw_before = fs::read_to_string(&programs_path).unwrap();
        let report2 = setup_herdr(&paths, false).unwrap();
        assert!(report2.warnings.is_empty());
        assert!(report2
            .lines
            .iter()
            .any(|l| l.contains("programs ") && l.contains("eixo entry already present")));
        assert_eq!(fs::read_to_string(&programs_path).unwrap(), raw_before);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn setup_herdr_preserves_existing_programs_entries_and_unrelated_keys() {
        let root = fresh_temp_dir("programs-preserve");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        fs::create_dir_all(&paths.herdr_app_home).unwrap();
        fs::write(
            paths.programs_path(),
            r#"{
  "shells": ["xonsh"],
  "interpreters": ["pipx"],
  "programs": {
    "claude": { "run": ["/home/user/.local/bin/eixo", "claude"] },
    "codex": { "run": ["/home/user/.local/bin/eixo", "codex"] }
  }
}
"#,
        )
        .unwrap();

        let report = setup_herdr(&paths, false).unwrap();
        assert!(report.warnings.is_empty());
        assert!(report
            .lines
            .iter()
            .any(|l| l.contains("added eixo launcher entry")));

        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(paths.programs_path()).unwrap()).unwrap();
        assert_eq!(parsed["shells"], serde_json::json!(["xonsh"]));
        assert_eq!(parsed["interpreters"], serde_json::json!(["pipx"]));
        assert_eq!(
            parsed["programs"]["claude"]["run"],
            serde_json::json!(["/home/user/.local/bin/eixo", "claude"])
        );
        assert_eq!(
            parsed["programs"]["codex"]["run"],
            serde_json::json!(["/home/user/.local/bin/eixo", "codex"])
        );
        assert_eq!(
            parsed["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );
        assert_eq!(parsed["programs"]["eixo"]["name"], "eixo");
        assert_eq!(parsed["programs"]["eixo"]["icon"], "icons/agent.svg");
        assert_eq!(parsed["programs"]["eixo"]["tint"], true);

        // Existing custom eixo entry keeps user fields and only fills missing icon/name.
        let custom_root = fresh_temp_dir("programs-custom");
        let custom_paths = HerdrPaths {
            config_dir: custom_root.join("eixo"),
            herdr_app_home: custom_root.join("herdr-app"),
        };
        fs::create_dir_all(&custom_paths.herdr_app_home).unwrap();
        fs::write(
            custom_paths.programs_path(),
            r##"{
  "programs": {
    "eixo": { "run": ["/opt/eixo"], "tile": "#223344" }
  }
}
"##,
        )
        .unwrap();
        let report_custom = setup_herdr(&custom_paths, false).unwrap();
        assert!(report_custom.warnings.is_empty());
        let custom_parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(custom_paths.programs_path()).unwrap())
                .unwrap();
        assert_eq!(
            custom_parsed["programs"]["eixo"]["run"],
            serde_json::json!(["/opt/eixo"])
        );
        assert_eq!(custom_parsed["programs"]["eixo"]["tile"], "#223344");
        assert_eq!(custom_parsed["programs"]["eixo"]["name"], "eixo");
        assert_eq!(custom_parsed["programs"]["eixo"]["icon"], "icons/agent.svg");
        assert_eq!(custom_parsed["programs"]["eixo"]["tint"], true);

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&custom_root).unwrap();
    }

    #[test]
    fn setup_herdr_recovers_from_corrupt_or_invalid_programs_json() {
        let root = fresh_temp_dir("programs-corrupt");

        // 1. Corrupt JSON triggers backup + warning + clean recovery
        let bad_paths = HerdrPaths {
            config_dir: root.join("eixo1"),
            herdr_app_home: root.join("herdr1"),
        };
        fs::create_dir_all(&bad_paths.herdr_app_home).unwrap();
        fs::write(bad_paths.programs_path(), "{not valid json").unwrap();
        let report = setup_herdr(&bad_paths, false).unwrap();
        assert!(report
            .warnings
            .iter()
            .any(|w| w.contains("programs.json could not be parsed")));
        assert!(bad_paths.herdr_app_home.join("programs.json.bak").is_file());
        let recovered: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(bad_paths.programs_path()).unwrap()).unwrap();
        assert_eq!(
            recovered["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );

        // 2. Non-object top-level JSON triggers backup + warning + clean recovery
        let arr_paths = HerdrPaths {
            config_dir: root.join("eixo2"),
            herdr_app_home: root.join("herdr2"),
        };
        fs::create_dir_all(&arr_paths.herdr_app_home).unwrap();
        fs::write(arr_paths.programs_path(), "[]").unwrap();
        let report_arr = setup_herdr(&arr_paths, false).unwrap();
        assert!(report_arr
            .warnings
            .iter()
            .any(|w| w.contains("programs.json was not a JSON object")));
        assert!(arr_paths.herdr_app_home.join("programs.json.bak").is_file());
        let recovered_arr: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(arr_paths.programs_path()).unwrap()).unwrap();
        assert_eq!(
            recovered_arr["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );

        // 3. Non-object "programs" field preserves sibling top-level keys
        let bad_prog_paths = HerdrPaths {
            config_dir: root.join("eixo3"),
            herdr_app_home: root.join("herdr3"),
        };
        fs::create_dir_all(&bad_prog_paths.herdr_app_home).unwrap();
        fs::write(
            bad_prog_paths.programs_path(),
            r#"{"shells": ["nu"], "programs": []}"#,
        )
        .unwrap();
        let report_bp = setup_herdr(&bad_prog_paths, false).unwrap();
        assert!(report_bp
            .warnings
            .iter()
            .any(|w| w.contains("non-object \"programs\" field")));
        let recovered_bp: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(bad_prog_paths.programs_path()).unwrap())
                .unwrap();
        assert_eq!(recovered_bp["shells"], serde_json::json!(["nu"]));
        assert_eq!(
            recovered_bp["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );

        // 4. Non-object "eixo" entry and invalid "eixo.run" are warned and repaired
        let bad_entry_paths = HerdrPaths {
            config_dir: root.join("eixo4"),
            herdr_app_home: root.join("herdr4"),
        };
        fs::create_dir_all(&bad_entry_paths.herdr_app_home).unwrap();
        fs::write(
            bad_entry_paths.programs_path(),
            r#"{"programs": {"eixo": true, "claude": {"run": ["claude"]}}}"#,
        )
        .unwrap();
        let report_be = setup_herdr(&bad_entry_paths, false).unwrap();
        assert!(report_be
            .warnings
            .iter()
            .any(|w| w.contains("programs.json eixo entry was replaced")));
        let recovered_be: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(bad_entry_paths.programs_path()).unwrap())
                .unwrap();
        assert_eq!(
            recovered_be["programs"]["claude"]["run"],
            serde_json::json!(["claude"])
        );
        assert_eq!(
            recovered_be["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );

        // 4b. Invalid "eixo.run" inside an object entry is warned and repaired
        let bad_run_paths = HerdrPaths {
            config_dir: root.join("eixo4b"),
            herdr_app_home: root.join("herdr4b"),
        };
        fs::create_dir_all(&bad_run_paths.herdr_app_home).unwrap();
        fs::write(
            bad_run_paths.programs_path(),
            r#"{"programs": {"eixo": {"name": "Eixo", "icon": "icons/agent.svg", "run": []}}}"#,
        )
        .unwrap();
        let report_br = setup_herdr(&bad_run_paths, false).unwrap();
        assert!(report_br
            .warnings
            .iter()
            .any(|w| w.contains("programs.json eixo.run was replaced")));
        let recovered_br: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(bad_run_paths.programs_path()).unwrap())
                .unwrap();
        assert_eq!(recovered_br["programs"]["eixo"]["name"], "Eixo");
        assert_eq!(
            recovered_br["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );

        // 5. Symlinked programs.json preserves the symlink
        let sym_paths = HerdrPaths {
            config_dir: root.join("eixo5"),
            herdr_app_home: root.join("herdr5"),
        };
        let dotfiles = root.join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        let real_programs = dotfiles.join("programs.json");
        fs::write(&real_programs, r#"{"programs": {"pi": {"run": ["pi"]}}}"#).unwrap();
        fs::create_dir_all(&sym_paths.herdr_app_home).unwrap();
        std::os::unix::fs::symlink(&real_programs, sym_paths.programs_path()).unwrap();
        setup_herdr(&sym_paths, false).unwrap();
        assert!(fs::symlink_metadata(sym_paths.programs_path())
            .unwrap()
            .file_type()
            .is_symlink());
        let sym_parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&real_programs).unwrap()).unwrap();
        assert_eq!(
            sym_parsed["programs"]["pi"]["run"],
            serde_json::json!(["pi"])
        );
        assert_eq!(
            sym_parsed["programs"]["eixo"]["run"],
            serde_json::json!(["eixo"])
        );

        // 6. Re-running with custom non-tinted icon preserves tint absence and exact bytes
        let nt_paths = HerdrPaths {
            config_dir: root.join("eixo6"),
            herdr_app_home: root.join("herdr6"),
        };
        fs::create_dir_all(&nt_paths.herdr_app_home).unwrap();
        let nt_raw = r#"{
  "programs": {
    "eixo": {
      "name": "Eixo",
      "icon": "my/eixo.svg",
      "run": ["eixo"]
    }
  }
}
"#;
        fs::write(nt_paths.programs_path(), nt_raw).unwrap();
        let report_nt = setup_herdr(&nt_paths, false).unwrap();
        assert!(report_nt.warnings.is_empty());
        assert_eq!(
            fs::read_to_string(nt_paths.programs_path()).unwrap(),
            nt_raw
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_hook_of_the_user_that_is_replaced_is_named() {
        let root = fresh_temp_dir("own-hook");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.settings_path(), r#"{"open_hook": "feh {path}"}"#).unwrap();
        let report = setup_herdr(&paths, false).unwrap();
        let said = ["open_hook was replaced, before it was: feh {path}"];
        assert_eq!(report.warnings, said);
        assert!(setup_herdr(&paths, false).unwrap().warnings.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Runs one of the installed scripts, with the programs in `root` before all others. None if there is no Python here.
    fn python(
        root: &Path,
        script: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Option<std::process::Output> {
        let mut command = Command::new(find_executable("python3")?);
        command.env_remove("HYPRLAND_INSTANCE_SIGNATURE");
        command.arg(script).args(args).envs(env.iter().copied());
        let path = std::env::var("PATH").unwrap_or_default();
        command.env("PATH", format!("{}:{path}", root.display()));
        command.env("XDG_CACHE_HOME", root);
        command.env("EIXO_CACHE_DIR", root.join("eixo-cache"));
        command.env("HERDR_APP_HOME", root.join("herdr-app"));
        Some(command.output().unwrap())
    }

    #[test]
    fn a_file_that_is_older_than_all_in_the_cache_of_the_viewer_can_be_opened() {
        let root = fresh_temp_dir("viewer-cache");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        setup_herdr(&paths, false).unwrap();
        let cache = paths.herdr_app_home.join("data/eixo_viewer");
        fs::create_dir_all(&cache).unwrap();
        for n in 0..50 {
            fs::write(cache.join(format!("loc-{n}.txt")), "x").unwrap();
        }
        let old = root.join("old.png");
        fs::write(&old, "no real image").unwrap();
        let file = fs::File::options().write(true).open(&old).unwrap();
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        file.set_modified(long_ago).unwrap();

        let fetch = paths.viewer_mod_dir().join("fetch.py");
        let args = [
            "prepare",
            "--kind",
            "image",
            "--path",
            old.to_str().unwrap(),
        ];
        if let Some(done) = python(&root, &fetch, &args, &[]) {
            let said: serde_json::Value = serde_json::from_slice(&done.stdout).unwrap();
            let shown = paths.herdr_app_home.join(said["rel"].as_str().unwrap());
            assert!(shown.is_file(), "{said}");
            assert!(fs::read_dir(&cache).unwrap().count() <= 41);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_hook_says_in_one_line_what_went_wrong() {
        let root = fresh_temp_dir("hook-fails");
        let hook = root.join(HOOK_FILENAME);
        install_file(&hook, HERDR_HOOK_PY.as_bytes(), 0o755).unwrap();
        fs::write(root.join("hc"), "#!/bin/sh\necho 'no daemon' >&2\nexit 1\n").unwrap();
        fs::set_permissions(root.join("hc"), fs::Permissions::from_mode(0o755)).unwrap();
        let run = |tid: &str| {
            let env = [("HC_TERMINAL_ID", tid), ("EIXO_BG_TASK_ID", "t")];
            python(&root, &hook, &["bg", "started"], &env)
        };
        if let (Some(outside), Some(failed)) = (run(""), run("tid")) {
            assert!(outside.status.success() && outside.stderr.is_empty());
            assert_eq!(failed.status.code(), Some(1));
            let said = String::from_utf8_lossy(&failed.stderr).into_owned();
            assert_eq!(said, "herdr-hook: no daemon\n");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn subagent_open_toggles_between_side_pane_and_parked_hidden_state() {
        let Some(python_bin) = find_executable("python3") else {
            return;
        };
        let root = fresh_temp_dir("subagent-toggle");
        let hook = root.join(HOOK_FILENAME);
        install_file(&hook, HERDR_HOOK_PY.as_bytes(), 0o755).unwrap();

        let mock_state = root.join("mock-herdr.json");
        let call_log = root.join("calls.log");
        fs::write(
            &mock_state,
            r#"{"active_tab":"tab-other","live":{},"panes":{},"next_tid":1,"next_pane":1}"#,
        )
        .unwrap();

        let fake_hc = format!(
            r#"#!{py}
import json, os, sys
state_path = os.environ["MOCK_HERDR_STATE"]
log_path = os.environ["MOCK_HERDR_LOG"]
args = sys.argv[1:]
with open(log_path, "a", encoding="utf-8") as f:
    f.write("hc " + " ".join(args) + "\n")
with open(state_path, "r", encoding="utf-8") as f:
    st = json.load(f)
if args[:1] == ["run"]:
    name = args[args.index("--name") + 1] if "--name" in args else ""
    parent = args[args.index("--parent") + 1] if "--parent" in args else ""
    if any(info.get("name") == name for info in st["live"].values()):
        print(f"name {{name!r}} already in use", file=sys.stderr)
        sys.exit(1)
    tid = f"t{{st['next_tid']}}"
    st["next_tid"] += 1
    st["live"][tid] = {{"name": name, "parent": parent}}
    with open(state_path, "w", encoding="utf-8") as f:
        json.dump(st, f)
    print(json.dumps({{"address": tid}}))
elif args[:2] == ["get", "--json"]:
    target = args[2]
    found = None
    if target in st["live"]:
        found = (target, st["live"][target])
    else:
        for tid, info in st["live"].items():
            if info.get("name") == target:
                found = (tid, info)
                break
    if found:
        tid, info = found
        print(json.dumps({{"address": tid, "state": "live", "name": info.get("name"), "parent": info.get("parent")}}))
    else:
        sys.exit(1)
elif args[:2] == ["ls", "--json"]:
    terms = [
        {{"address": tid, "state": "live", "name": info.get("name"), "parent": info.get("parent")}}
        for tid, info in st["live"].items()
    ]
    print(json.dumps({{"terminals": terms}}))
elif args[:1] == ["kill"]:
    tid = args[1]
    st["live"].pop(tid, None)
    st["panes"].pop(tid, None)
    with open(state_path, "w", encoding="utf-8") as f:
        json.dump(st, f)
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(&root.join("hc"), fake_hc.as_bytes(), 0o755).unwrap();

        let fake_app = format!(
            r#"#!{py}
import json, os, sys
state_path = os.environ["MOCK_HERDR_STATE"]
log_path = os.environ["MOCK_HERDR_LOG"]
args = sys.argv[1:]
if args[:1] == ["do"]:
    with open(log_path, "a", encoding="utf-8") as f:
        f.write("do " + " ".join(args[1:]) + "\n")
with open(state_path, "r", encoding="utf-8") as f:
    st = json.load(f)
if args[:1] == ["status"]:
    print(json.dumps({{"tab": st["active_tab"]}}))
elif args[:1] == ["ls"]:
    live_children = list(st["live"].keys())
    parent_tab_terms = [
        {{"terminal": "t-parent", "pane": "p-parent", "sub_agents": live_children}},
    ]
    other_tab_terms = []
    for tid, info in st["panes"].items():
        entry = {{"terminal": tid, "pane": info["pane"], "sub_agents": []}}
        if info["tab"] == "tab-parent":
            parent_tab_terms.append(entry)
        else:
            other_tab_terms.append(entry)
    print(json.dumps({{
        "spaces": [{{
            "id": "sp1",
            "tabs": [
                {{"id": "tab-parent", "terminals": parent_tab_terms}},
                {{"id": "tab-other", "terminals": other_tab_terms}},
            ],
        }}]
    }}))
elif args[:2] == ["do", "terminal.keep"]:
    tid = args[args.index("--terminal") + 1]
    pane = f"p{{st['next_pane']}}"
    st["next_pane"] += 1
    st["panes"][tid] = {{"tab": "tab-parent", "pane": pane}}
    with open(state_path, "w", encoding="utf-8") as f:
        json.dump(st, f)
    print(json.dumps({{"ok": True, "terminal": tid, "pane": pane}}))
elif args[:2] == ["do", "terminal.park"]:
    tid = args[args.index("--terminal") + 1]
    st["panes"].pop(tid, None)
    with open(state_path, "w", encoding="utf-8") as f:
        json.dump(st, f)
    print(json.dumps({{"ok": True}}))
elif args[:2] == ["do", "pane.focus"]:
    print(json.dumps({{"ok": True}}))
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(&root.join("herdr-app"), fake_app.as_bytes(), 0o755).unwrap();

        let state_str = mock_state.to_string_lossy().into_owned();
        let log_str = call_log.to_string_lossy().into_owned();
        let run = |action: &str| {
            let env = [
                ("HC_TERMINAL_ID", "t-parent"),
                ("EIXO_SUBAGENT_ID", "sa-toggle"),
                ("EIXO_SUBAGENT_TITLE", "Worker"),
                ("MOCK_HERDR_STATE", state_str.as_str()),
                ("MOCK_HERDR_LOG", log_str.as_str()),
            ];
            python(&root, &hook, &["subagent", action], &env).unwrap()
        };

        // 1. Started while another tab is active: spawns hidden child under parent, no pane.
        let out = run("started");
        assert!(
            out.status.success(),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "closed");
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mock_state).unwrap()).unwrap();
        assert!(st["live"]["t1"].is_object());
        assert!(st["panes"].as_object().unwrap().is_empty());

        // Switch active tab to parent tab.
        let mut st_mut = st;
        st_mut["active_tab"] = serde_json::json!("tab-parent");
        fs::write(&mock_state, serde_json::to_string(&st_mut).unwrap()).unwrap();

        // 2. First click (`open`): opens side panel to the right and focuses it.
        let out = run("open");
        assert!(
            out.status.success(),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "open");
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mock_state).unwrap()).unwrap();
        assert_eq!(st["panes"]["t1"]["pane"], "p1");
        assert_eq!(st["next_tid"], 2, "must reuse spawned child terminal");

        // 3. Second click (`open`) even if state cache was wiped: recovers live t1 by name and parks it.
        let _ = fs::remove_file(root.join("eixo-cache/herdr-hook-state.json"));
        let out = run("open");
        assert!(
            out.status.success(),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "closed");
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mock_state).unwrap()).unwrap();
        assert!(st["live"]["t1"].is_object(), "parked child must stay alive");
        assert!(
            st["panes"].as_object().unwrap().is_empty(),
            "pane must be removed when parked"
        );

        // 4. Third click (`open`): reopens side panel reusing the same live terminal.
        let out = run("open");
        assert!(
            out.status.success(),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mock_state).unwrap()).unwrap();
        assert_eq!(st["panes"]["t1"]["pane"], "p2");
        assert_eq!(st["next_tid"], 2, "must still reuse t1 without respawning");

        // 5. If the pane lives in another tab, `open` focuses it instead of parking it.
        let mut st_other = st;
        st_other["panes"]["t1"]["tab"] = serde_json::json!("tab-other");
        fs::write(&mock_state, serde_json::to_string(&st_other).unwrap()).unwrap();
        let out = run("open");
        assert!(
            out.status.success(),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mock_state).unwrap()).unwrap();
        assert_eq!(
            st["panes"]["t1"]["pane"], "p2",
            "pane in another tab must stay open and be focused"
        );

        // 6. Park it back from parent tab, then `ended` kills the parked terminal cleanly.
        let mut st_back = st;
        st_back["panes"]["t1"]["tab"] = serde_json::json!("tab-parent");
        fs::write(&mock_state, serde_json::to_string(&st_back).unwrap()).unwrap();
        assert!(run("open").status.success());
        assert!(run("ended").status.success());
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mock_state).unwrap()).unwrap();
        assert!(st["live"].as_object().unwrap().is_empty());

        let log = fs::read_to_string(&call_log).unwrap();
        assert!(log.contains("do terminal.keep --terminal t1 --place right"));
        assert!(log.contains("do terminal.park --terminal t1"));
        assert!(log.contains("do pane.focus --pane p-parent"));
        assert!(log.contains("hc kill t1"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn setup_herdr_shell_quotes_hook_paths_with_spaces() {
        let root = fresh_temp_dir("spaces dir");
        let paths = HerdrPaths {
            config_dir: root.join("my eixo config"),
            herdr_app_home: root.join("my herdr app"),
        };

        setup_herdr(&paths, false).unwrap();
        let (loaded, warn) = Settings::load_from(&paths.settings_path());
        assert!(warn.is_none());
        let expected_quoted = posix_shell_quote(&paths.hook_path().to_string_lossy());
        assert!(expected_quoted.starts_with('\''));
        assert_eq!(
            loaded.background_task_hook,
            format!("{expected_quoted} bg {{action}}")
        );
        assert_eq!(
            loaded.subagent_hook,
            format!("{expected_quoted} subagent {{action}}")
        );
        assert_eq!(loaded.open_hook, format!("{expected_quoted} open"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn setup_herdr_preserves_symlinked_settings_and_recovers_from_corrupt_json() {
        let root = fresh_temp_dir("symlink-and-corrupt");
        let dotfiles = root.join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        let real_settings = dotfiles.join("settings.json");
        fs::write(&real_settings, r#"{"toast_duration_secs": 9}"#).unwrap();

        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        fs::create_dir_all(&paths.config_dir).unwrap();
        std::os::unix::fs::symlink(&real_settings, paths.settings_path()).unwrap();

        setup_herdr(&paths, false).unwrap();
        assert!(
            fs::symlink_metadata(paths.settings_path())
                .unwrap()
                .file_type()
                .is_symlink(),
            "settings.json symlink must be preserved"
        );
        let (loaded, warn) = Settings::load_from(&real_settings);
        assert!(warn.is_none());
        assert_eq!(loaded.toast_duration_secs, 9);
        assert!(loaded.open_hook.ends_with("herdr-hook.py open"));

        // Corrupt settings.json triggers backup + warning but still configures hooks cleanly.
        let bad_paths = HerdrPaths {
            config_dir: root.join("bad_eixo"),
            herdr_app_home: root.join("bad_herdr"),
        };
        fs::create_dir_all(&bad_paths.config_dir).unwrap();
        fs::write(bad_paths.settings_path(), "{not valid json").unwrap();
        let report = setup_herdr(&bad_paths, false).unwrap();
        assert!(!report.warnings.is_empty());
        assert!(bad_paths.config_dir.join("settings.json.bak").is_file());
        let (repaired, warn2) = Settings::load_from(&bad_paths.settings_path());
        assert!(warn2.is_none());
        assert!(repaired.subagent_hook_auto);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn viewer_live_request_in_render_does_not_stall_and_stale_snapshot_reads_live_hc() {
        let Some(node) = find_executable("node") else {
            return;
        };
        let root = fresh_temp_dir("viewer-render-live");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        setup_herdr(&paths, false).unwrap();

        // Rewrite bare Herdr imports to local test stubs so Node can execute main.js directly.
        let main_src = fs::read_to_string(paths.viewer_mod_dir().join("main.js")).unwrap();
        let rewritten = main_src
            .replace("\"gpui-kit\"", "\"./stubs.mjs\"")
            .replace("\"gpui-base\"", "\"./stubs.mjs\"")
            .replace("\"herdr\"", "\"./stubs.mjs\"");
        fs::write(root.join("viewer.mjs"), rewritten).unwrap();

        let stubs = r#"
const proxyEl = () => new Proxy({}, {
  get(_t, prop) {
    if (prop === "then") return undefined;
    return () => proxyEl();
  },
});
export class View {}
export const div = () => proxyEl();
export const image = () => proxyEl();
export const svg = () => proxyEl();
export const h_flex = () => proxyEl();
export const v_flex = () => proxyEl();
export const Editor = { new: () => proxyEl() };
export const EditorState = { new: () => ({ release() {}, set_selected_range() {}, set_soft_wrap() {} }) };
export const TextView = { markdown: () => proxyEl() };

export const state = {
  terminals: [],
  focused: { terminal: "t1" },
  execCalls: [],
  hcCalls: [],
  hcGetResponse: null,
  execResponder: async (args) => {
    const idx = args.indexOf("--path");
    const p = idx >= 0 ? args[idx + 1] : "";
    const name = p.split("/").pop() || "img.png";
    return {
      stdout: JSON.stringify({
        ok: true,
        doc_kind: "image",
        name,
        rel: `data/eixo_viewer/${name}`,
        abs: p,
        orig_abs: p,
        width: 100,
        height: 80,
        size: 1234,
      }),
      stderr: "",
    };
  },
};

export const appHome = () => "/tmp/herdr";
export const checking = () => false;
export const closeOverlay = () => {};
export const focused = () => state.focused;
export const notify = () => {};
export const props = () => ({});
export const settings = () => ({ zoom: 1, font_size: 13, ui_font_size: 13 });
export const terminals = () => state.terminals;
export const theme = () => ({});
export const window = () => ({ visible: true });

export async function exec(cmd, args) {
  state.execCalls.push({ cmd, args });
  await Promise.resolve();
  return state.execResponder(args);
}

export async function hc(args) {
  state.hcCalls.push(args);
  await Promise.resolve();
  if (args[0] === "get" && state.hcGetResponse) {
    return { stdout: JSON.stringify(state.hcGetResponse), stderr: "" };
  }
  return { stdout: "", stderr: "" };
}
"#;
        fs::write(root.join("stubs.mjs"), stubs).unwrap();

        let harness = r#"
import assert from "node:assert/strict";
import EixoViewer from "./viewer.mjs";
import { state } from "./stubs.mjs";

function makeRuntime() {
  let currentPhase = "task";
  let notifications = 0;
  const pending = [];
  const errors = [];

  const makeCx = () => ({
    phase: () => currentPhase,
    focus_handle: () => ({ focus() {} }),
    notify() {
      if (currentPhase === "render") {
        throw new TypeError("cx.notify() is not allowed during the `render` phase");
      }
      notifications++;
    },
    spawn(body) {
      // Matches gpui-shell: body runs synchronously up to its first await.
      const p = Promise.resolve().then(() => {});
      let result;
      try {
        result = body(makeCx());
      } catch (e) {
        errors.push(e);
        return p;
      }
      const wrapped = Promise.resolve(result).catch((e) => {
        errors.push(e);
      });
      pending.push(wrapped);
      return wrapped;
    },
    timer: { every: () => ({ cancel() {} }) },
    stop_propagation() {},
  });

  const runIn = (phase, fn) => {
    const prev = currentPhase;
    currentPhase = phase;
    try {
      return fn(makeCx());
    } finally {
      currentPhase = prev;
    }
  };

  const drain = async () => {
    for (let i = 0; i < 20; i++) {
      await Promise.all(pending.splice(0));
      await new Promise((r) => setTimeout(r, 0));
    }
  };

  return { runIn, drain, errors, get notifications() { return notifications; } };
}

function openTerm(address, seq, path, ack) {
  const labels = {
    "eixo.open": JSON.stringify({ seq, kind: "image", path, title: path.split("/").pop() }),
  };
  if (ack !== undefined) labels["eixo.ack"] = String(ack);
  return { address, labels };
}

// 1. Live request arriving during render(cx) must NOT throw on cx.notify() and must finish loading.
{
  state.execCalls.length = 0;
  state.hcCalls.length = 0;
  state.hcGetResponse = null;
  state.terminals = [openTerm("t1", 100, "/tmp/first.png", 99)];

  const rt = makeRuntime();
  const v = new EixoViewer();
  rt.runIn("task", (cx) => v.init({}, cx));
  await rt.drain();
  assert.equal(v.loading, false);
  assert.equal(v.asset?.name, "first.png");
  assert.equal(state.hcCalls.filter((c) => c[0] === "get").length, 0);

  // Newer eixo.open arrives in terminals() and triggers render(cx).
  state.terminals = [openTerm("t1", 200, "/tmp/second.png", 100)];
  rt.runIn("render", (cx) => v.render(cx));
  assert.equal(v.loading, true, "render pass should enter loading state immediately");
  assert.equal(v.asset, null, "stale asset must be cleared while loading new request");

  await rt.drain();
  assert.deepEqual(rt.errors, [], "render-phase live request must not reject");
  assert.equal(v.loading, false, "live request must finish loading instead of hanging");
  assert.equal(v.asset?.name, "second.png");
  assert.ok(state.hcCalls.some((c) => c[0] === "label" && c[2] === "eixo.ack=200"));
}

// 2. Stale already-acked snapshot on init() checks live hc get and skips flashing old image.
{
  state.execCalls.length = 0;
  state.hcCalls.length = 0;
  state.terminals = [openTerm("t1", 100, "/tmp/old.png", 100)];
  state.hcGetResponse = openTerm("t1", 200, "/tmp/fresh.png", 100);

  const rt = makeRuntime();
  const v = new EixoViewer();
  rt.runIn("task", (cx) => v.init({}, cx));
  // A render while hc get is still in flight must not start loading the stale already-acked snapshot.
  rt.runIn("render", (cx) => v.render(cx));
  await rt.drain();

  assert.deepEqual(rt.errors, []);
  assert.equal(v.loading, false);
  assert.equal(v.asset?.name, "fresh.png");
  assert.equal(state.execCalls.length, 1, "must only prepare fresh.png without flashing old.png");
  assert.ok(state.execCalls[0].args.includes("/tmp/fresh.png"));
  assert.ok(state.hcCalls.some((c) => c[0] === "label" && c[2] === "eixo.ack=200"));
}

// 3. Manual reopen (both snapshot and hc get have already-acked seq) still displays last file.
{
  state.execCalls.length = 0;
  state.hcCalls.length = 0;
  state.terminals = [openTerm("t1", 100, "/tmp/last.png", 100)];
  state.hcGetResponse = openTerm("t1", 100, "/tmp/last.png", 100);

  const rt = makeRuntime();
  const v = new EixoViewer();
  rt.runIn("task", (cx) => v.init({}, cx));
  await rt.drain();

  assert.deepEqual(rt.errors, []);
  assert.equal(v.loading, false);
  assert.equal(v.asset?.name, "last.png");
}
"#;
        fs::write(root.join("run.mjs"), harness).unwrap();

        let out = Command::new(node)
            .arg(root.join("run.mjs"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "viewer JS test failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn open_hook_triggers_focused_connected_remote_herdr_peer() {
        let Some(python_bin) = find_executable("python3") else {
            return;
        };
        let root = fresh_temp_dir("remote-open-hook");
        let hook = root.join(HOOK_FILENAME);
        install_file(&hook, HERDR_HOOK_PY.as_bytes(), 0o755).unwrap();

        let sample_img = root.join("sample.png");
        fs::write(&sample_img, b"png").unwrap();

        let state_path = root.join("remote-state.json");
        let call_log = root.join("calls.log");
        let remote_bin_dir = root.join("remote-bin");
        fs::create_dir_all(&remote_bin_dir).unwrap();

        // Local herdr-app is focused on a DIFFERENT terminal (`t-other`), not `t2s7`.
        let fake_local_app = format!(
            r#"#!{py}
import json, sys
if sys.argv[1:2] == ["status"]:
    print(json.dumps({{"agent": "t-other", "overlays": []}}))
else:
    print(json.dumps({{"ok": True}}))
"#,
            py = python_bin.display()
        );
        install_file(&root.join("herdr-app"), fake_local_app.as_bytes(), 0o755).unwrap();

        // Remote herdr-app & hc run inside `hc exec --on test-laptop -- ...`.
        let fake_remote_app = format!(
            r#"#!{py}
import json, os, sys
st_path = os.environ["MOCK_REMOTE_STATE"]
log_path = os.environ["MOCK_REMOTE_LOG"]
with open(st_path, "r", encoding="utf-8") as f:
    st = json.load(f)
args = sys.argv[1:]
if args[:1] == ["status"]:
    print(json.dumps({{
        "agent": st["remote_agent"],
        "focused_pane": st.get("remote_pane"),
        "overlays": st.get("remote_overlays", []),
    }}))
elif args[:1] == ["ls"]:
    print(json.dumps({{
        "spaces": [{{
            "id": "desktop/sp1",
            "tabs": [{{
                "id": "desktop/tb1",
                "terminals": [{{"terminal": st.get("remote_pane_term"), "pane": st.get("remote_pane")}}],
            }}],
        }}]
    }}))
elif args[:3] == ["do", "mod.open", "--name"]:
    mod = args[3]
    with open(log_path, "a", encoding="utf-8") as f:
        f.write(f"remote-do mod.open {{mod}}\n")
    st.setdefault("remote_overlays", []).append(mod)
    if st.get("ack_on_open") and st.get("open_seq"):
        st["ack_seq"] = st["open_seq"]
    with open(st_path, "w", encoding="utf-8") as f:
        json.dump(st, f)
    print(json.dumps({{"ok": True}}))
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(
            &remote_bin_dir.join("herdr-app"),
            fake_remote_app.as_bytes(),
            0o755,
        )
        .unwrap();

        let fake_remote_hc = format!(
            r#"#!{py}
import json, sys
if sys.argv[1:4] == ["machine", "ls", "--json"]:
    print(json.dumps({{"machines": [{{"id": "core-desktop-123", "name": "test-desktop", "state": "connected"}}]}}))
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(&remote_bin_dir.join("hc"), fake_remote_hc.as_bytes(), 0o755).unwrap();

        let fake_local_hc = format!(
            r#"#!{py}
import json, os, subprocess, sys
st_path = os.environ["MOCK_REMOTE_STATE"]
log_path = os.environ["MOCK_REMOTE_LOG"]
remote_bin = os.environ["MOCK_REMOTE_BIN"]
with open(st_path, "r", encoding="utf-8") as f:
    st = json.load(f)
args = sys.argv[1:]
if args[:3] == ["machine", "ls", "--json"]:
    print(json.dumps({{"machines": [{{"id": "core-mac-456", "name": "test-laptop", "state": "connected", "temporary": False}}]}}))
elif args[:3] == ["server", "status", "--json"]:
    print(json.dumps({{"core": {{"id": "core-desktop-123", "name": "omarchy"}}}}))
elif args[:1] == ["label"]:
    tid, kv = args[1], args[2]
    k, _, v = kv.partition("=")
    if k == "eixo.open":
        if v:
            st["open_seq"] = str(json.loads(v)["seq"])
            if st.get("watcher_acks_immediately"):
                st["ack_seq"] = st["open_seq"]
        else:
            st["open_cleared"] = True
        with open(st_path, "w", encoding="utf-8") as f:
            json.dump(st, f)
elif args[:2] == ["get", "--json"]:
    labels = {{}}
    if st.get("ack_seq"):
        labels["eixo.ack"] = st["ack_seq"]
    print(json.dumps({{"address": args[2], "state": "live", "labels": labels}}))
elif args[:1] == ["exec"]:
    with open(log_path, "a", encoding="utf-8") as f:
        f.write("hc-exec " + args[2] + "\n")
    sep = args.index("--")
    cmd = args[sep + 1:]
    env = os.environ.copy()
    env["PATH"] = remote_bin + ":" + env.get("PATH", "")
    proc = subprocess.run(cmd, env=env)
    sys.exit(proc.returncode)
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(&root.join("hc"), fake_local_hc.as_bytes(), 0o755).unwrap();

        let img_str = sample_img.to_string_lossy().into_owned();
        let st_str = state_path.to_string_lossy().into_owned();
        let log_str = call_log.to_string_lossy().into_owned();
        let rbin_str = remote_bin_dir.to_string_lossy().into_owned();
        let run_open = || {
            let env = [
                ("HC_TERMINAL_ID", "t2s7"),
                ("EIXO_OPEN_KIND", "image"),
                ("EIXO_OPEN_PATH", img_str.as_str()),
                ("MOCK_REMOTE_STATE", st_str.as_str()),
                ("MOCK_REMOTE_LOG", log_str.as_str()),
                ("MOCK_REMOTE_BIN", rbin_str.as_str()),
            ];
            python(&root, &hook, &["open"], &env).unwrap()
        };

        // 1. Remote peer is focused on `test-desktop/t2s7` (even though local herdr-app is on `t-other`):
        //    hook triggers remote `mod.open --name eixo_viewer` and returns 0 on ACK.
        fs::write(
            &state_path,
            r#"{"remote_agent":"test-desktop/t2s7","remote_overlays":[],"ack_on_open":true}"#,
        )
        .unwrap();
        let _ = fs::remove_file(&call_log);
        let out = run_open();
        assert!(
            out.status.success(),
            "remote focused peer should open eixo_viewer: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let log = fs::read_to_string(&call_log).unwrap();
        assert!(log.contains("hc-exec test-laptop"));
        assert!(log.contains("remote-do mod.open eixo_viewer"));

        // 2. Remote peer is focused on a DIFFERENT terminal (`test-desktop/t999`):
        //    hook must NOT call mod.open on remote, clears stale label, and exits 1 for TUI fallback.
        fs::write(
            &state_path,
            r#"{"remote_agent":"test-desktop/t999","remote_overlays":[],"ack_on_open":true}"#,
        )
        .unwrap();
        let _ = fs::remove_file(&call_log);
        let out = run_open();
        assert_eq!(out.status.code(), Some(1));
        let log = fs::read_to_string(&call_log).unwrap();
        assert!(log.contains("hc-exec test-laptop"));
        assert!(!log.contains("remote-do mod.open"));
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        assert_eq!(st["open_cleared"], true);

        // 3. Layout watcher already ACKed during the grace window:
        //    hook returns 0 immediately without calling `hc exec`.
        fs::write(
            &state_path,
            r#"{"remote_agent":"test-desktop/t2s7","remote_overlays":[],"watcher_acks_immediately":true}"#,
        )
        .unwrap();
        let _ = fs::remove_file(&call_log);
        let out = run_open();
        assert!(out.status.success());
        assert!(
            !call_log.exists(),
            "layout watcher ACK must skip hc exec remote trigger"
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn viewer_fetch_open_native_omits_dash_dash_and_download_refreshes_mtime() {
        let Some(python_bin) = find_executable("python3") else {
            return;
        };
        let root = fresh_temp_dir("fetch-open-download");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        setup_herdr(&paths, false).unwrap();

        let sample = root.join("pic.png");
        fs::write(&sample, b"png-bytes").unwrap();
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options()
            .write(true)
            .open(&sample)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();

        let opener_log = root.join("opener.log");
        let opener_name = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let fake_opener = format!(
            r#"#!{py}
import os, sys
args = sys.argv[1:]
with open(os.environ["MOCK_OPENER_LOG"], "a", encoding="utf-8") as f:
    f.write(" ".join(args) + "\n")
if "--" in args:
    print("xdg-open: unexpected option '--'", file=sys.stderr)
    sys.exit(1)
if os.environ.get("MOCK_OPENER_FAIL") == "1":
    print("no application registered", file=sys.stderr)
    sys.exit(3)
"#,
            py = python_bin.display()
        );
        install_file(&root.join(opener_name), fake_opener.as_bytes(), 0o755).unwrap();

        let fetch = paths.viewer_mod_dir().join("fetch.py");
        let log_str = opener_log.to_string_lossy().into_owned();
        let sample_str = sample.to_string_lossy().into_owned();

        // 1. open-native passes resolved path directly without `--`.
        let out = python(
            &root,
            &fetch,
            &["open-native", &format!("--src={sample_str}")],
            &[("MOCK_OPENER_LOG", log_str.as_str())],
        )
        .unwrap();
        assert!(
            out.status.success(),
            "open-native failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(said["ok"], true);
        let logged = fs::read_to_string(&opener_log).unwrap();
        assert!(!logged.contains("--"), "must not pass `--` to opener");
        assert!(logged.trim().ends_with("pic.png"));

        // 2. open-native surfaces immediate opener errors instead of falsely returning ok.
        let out_fail = python(
            &root,
            &fetch,
            &["open-native", &format!("--src={sample_str}")],
            &[
                ("MOCK_OPENER_LOG", log_str.as_str()),
                ("MOCK_OPENER_FAIL", "1"),
            ],
        )
        .unwrap();
        assert_eq!(out_fail.status.code(), Some(1));
        let said_fail: serde_json::Value = serde_json::from_slice(&out_fail.stdout).unwrap();
        assert_eq!(said_fail["ok"], false);
        assert!(said_fail["error"]
            .as_str()
            .unwrap()
            .contains("no application registered"));

        // 3. download copies to dest-dir with a fresh mtime (not the stale source mtime).
        let dl_dir = root.join("downloads");
        let dl_str = dl_dir.to_string_lossy().into_owned();
        let out_dl = python(
            &root,
            &fetch,
            &[
                "download",
                &format!("--src={sample_str}"),
                "--name=renamed.png",
                &format!("--dest-dir={dl_str}"),
            ],
            &[],
        )
        .unwrap();
        assert!(out_dl.status.success());
        let dl_json: serde_json::Value = serde_json::from_slice(&out_dl.stdout).unwrap();
        assert_eq!(dl_json["ok"], true);
        let dest = PathBuf::from(dl_json["dest"].as_str().unwrap());
        assert_eq!(fs::read(&dest).unwrap(), b"png-bytes");
        assert!(
            fs::metadata(&dest).unwrap().modified().unwrap() > long_ago,
            "downloaded file should have a fresh mtime"
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn open_hook_accepts_audio_and_play_streams_to_focused_remote_peer() {
        let Some(python_bin) = find_executable("python3") else {
            return;
        };
        let root = fresh_temp_dir("remote-audio");
        let hook = root.join(HOOK_FILENAME);
        install_file(&hook, HERDR_HOOK_PY.as_bytes(), 0o755).unwrap();

        let sample_mp3 = root.join("clip.mp3");
        fs::write(&sample_mp3, b"fake-mp3-bytes").unwrap();

        let state_path = root.join("state.json");
        let call_log = root.join("calls.log");
        let remote_bin_dir = root.join("remote-bin");
        fs::create_dir_all(&remote_bin_dir).unwrap();

        let fake_local_app = format!(
            r#"#!{py}
import json, os, sys
with open(os.environ["MOCK_STATE"], "r", encoding="utf-8") as f:
    st = json.load(f)
if sys.argv[1:2] == ["status"]:
    print(json.dumps({{"agent": st.get("local_agent", "t-other"), "overlays": []}}))
else:
    print(json.dumps({{"ok": True}}))
"#,
            py = python_bin.display()
        );
        install_file(&root.join("herdr-app"), fake_local_app.as_bytes(), 0o755).unwrap();

        let fake_pactl = format!(
            r#"#!{py}
import json, os
with open(os.environ["MOCK_STATE"], "r", encoding="utf-8") as f:
    st = json.load(f)
print("Default Sink: " + st.get("local_sink", "auto_null"))
"#,
            py = python_bin.display()
        );
        install_file(&root.join("pactl"), fake_pactl.as_bytes(), 0o755).unwrap();

        let fake_ffplay = format!(
            r#"#!{py}
import os, sys
with open(os.environ["MOCK_LOG"], "a", encoding="utf-8") as f:
    f.write("local-ffplay " + " ".join(sys.argv[1:]) + "\n")
"#,
            py = python_bin.display()
        );
        install_file(&root.join("ffplay"), fake_ffplay.as_bytes(), 0o755).unwrap();

        let fake_remote_app = format!(
            r#"#!{py}
import json, os, sys
st_path = os.environ["MOCK_STATE"]
log_path = os.environ["MOCK_LOG"]
with open(st_path, "r", encoding="utf-8") as f:
    st = json.load(f)
args = sys.argv[1:]
if args[:1] == ["status"]:
    print(json.dumps({{"agent": st.get("remote_agent", ""), "overlays": st.get("remote_overlays", [])}}))
elif args[:3] == ["do", "mod.open", "--name"]:
    with open(log_path, "a", encoding="utf-8") as f:
        f.write("remote-mod-open " + args[3] + "\n")
    if st.get("ack_on_open", True) and st.get("open_seq"):
        st["ack_seq"] = st["open_seq"]
        with open(st_path, "w", encoding="utf-8") as f:
            json.dump(st, f)
    print(json.dumps({{"ok": True}}))
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(
            &remote_bin_dir.join("herdr-app"),
            fake_remote_app.as_bytes(),
            0o755,
        )
        .unwrap();

        let fake_remote_hyprctl = format!(
            r#"#!{py}
import json, os
with open(os.environ["MOCK_STATE"], "r", encoding="utf-8") as f:
    st = json.load(f)
dpms = st.get("remote_dpms", True)
print(json.dumps([{{"name": "eDP-1", "dpmsStatus": dpms, "disabled": False}}]))
"#,
            py = python_bin.display()
        );
        install_file(
            &remote_bin_dir.join("hyprctl"),
            fake_remote_hyprctl.as_bytes(),
            0o755,
        )
        .unwrap();

        let fake_remote_hc = format!(
            r#"#!{py}
import json, sys
if sys.argv[1:4] == ["machine", "ls", "--json"]:
    print(json.dumps({{"machines": [{{"id": "core-desktop", "name": "desktop", "state": "connected"}}]}}))
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(&remote_bin_dir.join("hc"), fake_remote_hc.as_bytes(), 0o755).unwrap();

        let fake_remote_ffplay = format!(
            r#"#!{py}
import os, sys
args = sys.argv[1:]
uri = args[-1] if args else ""
path = uri[5:] if uri.startswith("file:") else uri
data = open(path, "rb").read() if path and os.path.isfile(path) else b""
with open(os.environ["MOCK_LOG"], "a", encoding="utf-8") as f:
    f.write(f"remote-ffplay args={{' '.join(args)}} bytes={{len(data)}} payload={{data.decode('ascii', 'replace')}}\n")
"#,
            py = python_bin.display()
        );
        install_file(
            &remote_bin_dir.join("ffplay"),
            fake_remote_ffplay.as_bytes(),
            0o755,
        )
        .unwrap();

        let fake_local_hc = format!(
            r#"#!{py}
import json, os, subprocess, sys
st_path = os.environ["MOCK_STATE"]
log_path = os.environ["MOCK_LOG"]
remote_bin = os.environ["MOCK_REMOTE_BIN"]
with open(st_path, "r", encoding="utf-8") as f:
    st = json.load(f)
args = sys.argv[1:]
if args[:3] == ["machine", "ls", "--json"]:
    print(json.dumps({{"machines": [{{"id": "core-mac", "name": "macbook", "state": "connected", "temporary": False}}]}}))
elif args[:3] == ["server", "status", "--json"]:
    print(json.dumps({{"core": {{"id": "core-desktop", "name": "desktop"}}}}))
elif args[:1] == ["label"]:
    k, _, v = args[2].partition("=")
    if k == "eixo.open":
        if v:
            parsed = json.loads(v)
            st["open_seq"] = str(parsed["seq"])
            st["open_kind"] = parsed.get("kind", "")
        else:
            st["open_cleared"] = True
        with open(st_path, "w", encoding="utf-8") as f:
            json.dump(st, f)
elif args[:2] == ["get", "--json"]:
    labels = {{"eixo.ack": st["ack_seq"]}} if st.get("ack_seq") else {{}}
    print(json.dumps({{"address": args[2], "state": "live", "labels": labels}}))
elif args[:1] == ["exec"]:
    sep = args.index("--")
    cmd = args[sep + 1:]
    env = os.environ.copy()
    env["PATH"] = remote_bin + ":" + env.get("PATH", "")
    if st.get("remote_hypr"):
        env["HYPRLAND_INSTANCE_SIGNATURE"] = "mock-hypr"
    proc = subprocess.run(cmd, env=env)
    sys.exit(proc.returncode)
else:
    sys.exit(1)
"#,
            py = python_bin.display()
        );
        install_file(&root.join("hc"), fake_local_hc.as_bytes(), 0o755).unwrap();

        let mp3_str = sample_mp3.to_string_lossy().into_owned();
        let st_str = state_path.to_string_lossy().into_owned();
        let log_str = call_log.to_string_lossy().into_owned();
        let rbin_str = remote_bin_dir.to_string_lossy().into_owned();

        // 1. `open` accepts kind=audio and opens eixo_viewer on awake focused remote peer.
        fs::write(
            &state_path,
            r#"{"local_agent":"t-other","remote_agent":"desktop/t362","local_sink":"auto_null","remote_hypr":true,"remote_dpms":true}"#,
        )
        .unwrap();
        let out_open = python(
            &root,
            &hook,
            &["open"],
            &[
                ("HC_TERMINAL_ID", "t362"),
                ("EIXO_OPEN_KIND", "audio"),
                ("EIXO_OPEN_PATH", mp3_str.as_str()),
                ("MOCK_STATE", st_str.as_str()),
                ("MOCK_LOG", log_str.as_str()),
                ("MOCK_REMOTE_BIN", rbin_str.as_str()),
            ],
        )
        .unwrap();
        assert!(
            out_open.status.success(),
            "audio open should succeed: stderr={}",
            String::from_utf8_lossy(&out_open.stderr)
        );
        let st: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        assert_eq!(st["open_kind"], "audio");
        let log = fs::read_to_string(&call_log).unwrap();
        assert!(log.contains("remote-mod-open eixo_viewer"));

        // 1b. `open` falls back to TUI modal (exit 1) when remote peer's display is asleep (dpmsStatus=false).
        fs::write(
            &state_path,
            r#"{"local_agent":"t-other","remote_agent":"desktop/t362","remote_overlays":["eixo_viewer"],"remote_hypr":true,"remote_dpms":false}"#,
        )
        .unwrap();
        let _ = fs::remove_file(&call_log);
        let out_asleep = python(
            &root,
            &hook,
            &["open"],
            &[
                ("HC_TERMINAL_ID", "t362"),
                ("EIXO_OPEN_KIND", "audio"),
                ("EIXO_OPEN_PATH", mp3_str.as_str()),
                ("MOCK_STATE", st_str.as_str()),
                ("MOCK_LOG", log_str.as_str()),
                ("MOCK_REMOTE_BIN", rbin_str.as_str()),
            ],
        )
        .unwrap();
        assert_eq!(
            out_asleep.status.code(),
            Some(1),
            "sleeping remote peer must fall back to TUI modal"
        );
        let st_asleep: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        assert_eq!(st_asleep["open_cleared"], true);

        // 1c. `open` falls back to TUI modal when remote already_open overlay never ACKs.
        fs::write(
            &state_path,
            r#"{"local_agent":"t-other","remote_agent":"desktop/t362","remote_overlays":["eixo_viewer"],"ack_on_open":false}"#,
        )
        .unwrap();
        let out_noack = python(
            &root,
            &hook,
            &["open"],
            &[
                ("HC_TERMINAL_ID", "t362"),
                ("EIXO_OPEN_KIND", "audio"),
                ("EIXO_OPEN_PATH", mp3_str.as_str()),
                ("MOCK_STATE", st_str.as_str()),
                ("MOCK_LOG", log_str.as_str()),
                ("MOCK_REMOTE_BIN", rbin_str.as_str()),
            ],
        )
        .unwrap();
        assert_eq!(
            out_noack.status.code(),
            Some(1),
            "unacked remote overlay must not swallow open before TUI modal fallback"
        );

        // 2. `play` caches compressed audio on focused awake remote peer and plays it via ffplay.
        fs::write(
            &state_path,
            r#"{"local_agent":"t-other","remote_agent":"desktop/t362","local_sink":"auto_null","remote_hypr":true,"remote_dpms":true}"#,
        )
        .unwrap();
        let _ = fs::remove_file(&call_log);
        let cache_dir = root.join("cache");
        let cache_str = cache_dir.to_string_lossy().to_string();
        let out_play = python(
            &root,
            &hook,
            &["play", mp3_str.as_str(), "2.5"],
            &[
                ("HC_TERMINAL_ID", "t362"),
                ("XDG_CACHE_HOME", cache_str.as_str()),
                ("MOCK_STATE", st_str.as_str()),
                ("MOCK_LOG", log_str.as_str()),
                ("MOCK_REMOTE_BIN", rbin_str.as_str()),
            ],
        )
        .unwrap();
        assert!(out_play.status.success());
        let play_log = fs::read_to_string(&call_log).unwrap();
        assert!(
            play_log.contains("remote-ffplay args=")
                && play_log.contains("-ss 2.50")
                && play_log.contains("bytes=14 payload=fake-mp3-bytes"),
            "play_log={play_log}"
        );

        // 3. `play` plays locally when local herdr-app is focused with a real audio sink.
        fs::write(
            &state_path,
            r#"{"local_agent":"t362","remote_agent":"desktop/t362","local_sink":"alsa_output.usb-DAC"}"#,
        )
        .unwrap();
        let _ = fs::remove_file(&call_log);
        let out_local = python(
            &root,
            &hook,
            &["play", mp3_str.as_str(), "0"],
            &[
                ("HC_TERMINAL_ID", "t362"),
                ("MOCK_STATE", st_str.as_str()),
                ("MOCK_LOG", log_str.as_str()),
                ("MOCK_REMOTE_BIN", rbin_str.as_str()),
            ],
        )
        .unwrap();
        assert!(out_local.status.success());
        let local_log = fs::read_to_string(&call_log).unwrap();
        assert!(local_log.contains("local-ffplay"), "local_log={local_log}");
        assert!(
            !local_log.contains("remote-ffplay"),
            "local focused playback must not stream remotely: {local_log}"
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn viewer_fetch_audio_prepare_play_status_and_stop() {
        let Some(python_bin) = find_executable("python3") else {
            return;
        };
        let root = fresh_temp_dir("fetch-audio");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        setup_herdr(&paths, false).unwrap();

        let sample = root.join("song.mp3");
        fs::write(&sample, b"fake-audio-data").unwrap();
        let fetch = paths.viewer_mod_dir().join("fetch.py");
        let sample_str = sample.to_string_lossy().into_owned();

        // Fake ffplay that sleeps until terminated so we can verify PID tracking & stop.
        let fake_ffplay = format!(
            r#"#!{py}
import signal, sys, time
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
time.sleep(30)
"#,
            py = python_bin.display()
        );
        install_file(&root.join("ffplay"), fake_ffplay.as_bytes(), 0o755).unwrap();

        // 1. prepare detects audio kind and returns audio_local.
        let out_prep = python(
            &root,
            &fetch,
            &["prepare", "--kind", "audio", "--path", sample_str.as_str()],
            &[],
        )
        .unwrap();
        assert!(
            out_prep.status.success(),
            "prepare failed: {}",
            String::from_utf8_lossy(&out_prep.stderr)
        );
        let prep: serde_json::Value = serde_json::from_slice(&out_prep.stdout).unwrap();
        assert_eq!(prep["ok"], true);
        assert_eq!(prep["doc_kind"], "audio");
        let audio_local = prep["audio_local"].as_str().unwrap().to_string();
        assert!(Path::new(&audio_local).is_file());

        // 2. audio-play starts detached player; audio-status sees it alive.
        let out_play = python(
            &root,
            &fetch,
            &[
                "audio-play",
                &format!("--src={audio_local}"),
                "--start=1.25",
                "--speed=1.50",
            ],
            &[],
        )
        .unwrap();
        assert!(out_play.status.success());
        let played: serde_json::Value = serde_json::from_slice(&out_play.stdout).unwrap();
        assert_eq!(played["ok"], true);
        let pid = played["pid"].as_i64().unwrap();
        assert!(pid > 0);
        let pid_str = pid.to_string();

        let out_st = python(
            &root,
            &fetch,
            &["audio-status", &format!("--pid={pid_str}")],
            &[],
        )
        .unwrap();
        let st: serde_json::Value = serde_json::from_slice(&out_st.stdout).unwrap();
        assert_eq!(st["alive"], true);

        // 3. audio-stop with a different PID must NOT kill the current player.
        let out_wrong = python(
            &root,
            &fetch,
            &["audio-stop", &format!("--pid={}", pid + 99999)],
            &[],
        )
        .unwrap();
        let wrong: serde_json::Value = serde_json::from_slice(&out_wrong.stdout).unwrap();
        assert_eq!(wrong["stopped"], false);

        // 4. audio-stop with the active PID stops it cleanly.
        let out_stop = python(
            &root,
            &fetch,
            &["audio-stop", &format!("--pid={pid_str}")],
            &[],
        )
        .unwrap();
        let stopped: serde_json::Value = serde_json::from_slice(&out_stop.stdout).unwrap();
        assert_eq!(stopped["ok"], true);
        assert_eq!(stopped["stopped"], true);

        std::thread::sleep(std::time::Duration::from_millis(80));
        let out_st2 = python(
            &root,
            &fetch,
            &["audio-status", &format!("--pid={pid_str}")],
            &[],
        )
        .unwrap();
        let st2: serde_json::Value = serde_json::from_slice(&out_st2.stdout).unwrap();
        assert_eq!(st2["alive"], false);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn viewer_audio_autoplays_pauses_and_stops_on_close() {
        let Some(node) = find_executable("node") else {
            return;
        };
        let root = fresh_temp_dir("viewer-audio-js");
        let paths = HerdrPaths {
            config_dir: root.join("eixo"),
            herdr_app_home: root.join("herdr-app"),
        };
        setup_herdr(&paths, false).unwrap();

        let main_src = fs::read_to_string(paths.viewer_mod_dir().join("main.js")).unwrap();
        let rewritten = main_src
            .replace("\"gpui-kit\"", "\"./stubs.mjs\"")
            .replace("\"gpui-base\"", "\"./stubs.mjs\"")
            .replace("\"herdr\"", "\"./stubs.mjs\"");
        fs::write(root.join("viewer.mjs"), rewritten).unwrap();

        let stubs = r#"
const proxyEl = () => new Proxy({}, {
  get(_t, prop) {
    if (prop === "then") return undefined;
    return () => proxyEl();
  },
});
export class View {}
export const div = () => proxyEl();
export const image = () => proxyEl();
export const svg = () => proxyEl();
export const h_flex = () => proxyEl();
export const v_flex = () => proxyEl();
export const Editor = { new: () => proxyEl() };
export const EditorState = { new: () => ({ release() {}, set_selected_range() {}, set_soft_wrap() {} }) };
export const TextView = { markdown: () => proxyEl() };

export const state = {
  terminals: [],
  focused: { terminal: "desktop/t362" },
  execCalls: [],
  nextPid: 5000,
};

export const appHome = () => "/tmp/herdr";
export const checking = () => false;
export const closeOverlay = () => {};
export const focused = () => state.focused;
export const notify = () => {};
export const props = () => ({});
export const settings = () => ({ zoom: 1, font_size: 13, ui_font_size: 13 });
export const terminals = () => state.terminals;
export const theme = () => ({});
export const window = () => ({ visible: true });

export async function exec(cmd, args) {
  state.execCalls.push({ cmd, args });
  await Promise.resolve();
  const sub = args[1];
  if (sub === "prepare") {
    return {
      stdout: JSON.stringify({
        ok: true,
        doc_kind: "audio",
        name: "clip.mp3",
        rel: "data/eixo_viewer/aud-1.png",
        abs: "/tmp/herdr/data/eixo_viewer/aud-1.png",
        orig_abs: "/tmp/herdr/data/eixo_viewer/rem-1.mp3",
        audio_local: "/tmp/herdr/data/eixo_viewer/rem-1.mp3",
        width: 1200,
        height: 260,
        duration: 30.8,
        codec: "mp3",
        sample_rate: 48000,
        channels: 2,
        bit_rate: 192000,
        size: 750000,
      }),
      stderr: "",
    };
  }
  if (sub === "audio-play") {
    const pid = ++state.nextPid;
    return { stdout: JSON.stringify({ ok: true, pid, player: "ffplay" }), stderr: "" };
  }
  if (sub === "audio-stop") {
    return { stdout: JSON.stringify({ ok: true, stopped: true }), stderr: "" };
  }
  if (sub === "audio-status") {
    return { stdout: JSON.stringify({ ok: true, alive: true }), stderr: "" };
  }
  return { stdout: JSON.stringify({ ok: true }), stderr: "" };
}

export async function hc() {
  return { stdout: "", stderr: "" };
}
"#;
        fs::write(root.join("stubs.mjs"), stubs).unwrap();

        let harness = r#"
import assert from "node:assert/strict";
import EixoViewer from "./viewer.mjs";
import { state } from "./stubs.mjs";

const pending = [];
const makeCx = () => ({
  phase: () => "task",
  focus_handle: () => ({ focus() {} }),
  notify() {},
  spawn(body) {
    const p = Promise.resolve(body(makeCx()));
    pending.push(p);
    return p;
  },
  timer: { every: () => ({ cancel() {} }) },
  stop_propagation() {},
});
const drain = async () => {
  for (let i = 0; i < 10; i++) {
    await Promise.all(pending.splice(0));
    await new Promise((r) => setTimeout(r, 0));
  }
};

state.terminals = [{
  address: "desktop/t362",
  labels: { "eixo.open": JSON.stringify({ seq: 42, kind: "audio", path: "/tmp/clip.mp3", title: "Clip" }) },
}];

const v = new EixoViewer();
v.init({}, makeCx());
await drain();

assert.equal(v.loading, false);
assert.equal(v.isAudio(), true);
assert.equal(v.audioPlaying, true);
assert.equal(v.audioPid, 5001);
assert.ok(state.execCalls.some((c) => c.args[1] === "audio-play"));

// Render must not throw.
v.render(makeCx());

// Pause stops the active player.
v.toggleAudioPlay(makeCx());
await drain();
assert.equal(v.audioPlaying, false);
assert.equal(v.audioPid, null);
assert.ok(state.execCalls.some((c) => c.args[1] === "audio-stop" && c.args.includes("5001")));

// Resume starts a new player, then close() stops it.
v.toggleAudioPlay(makeCx());
await drain();
assert.equal(v.audioPlaying, true);
assert.equal(v.audioPid, 5002);

v.close();
await drain();
assert.equal(v.audioPlaying, false);
assert.ok(state.execCalls.some((c) => c.args[1] === "audio-stop" && c.args.includes("5002")));
"#;
        fs::write(root.join("run.mjs"), harness).unwrap();

        let out = Command::new(node)
            .arg(root.join("run.mjs"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "viewer audio JS test failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        fs::remove_dir_all(&root).unwrap();
    }
}
