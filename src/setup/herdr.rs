//! Herdr multiplexer setup: installs `herdr-hook.py`, configures eixo's hook settings,
//! and installs the `eixo_viewer` modal mod into Herdr's app home.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bridge::client::default_config_dir;
use crate::posix_shell_quote;
use crate::setup::{find_executable, install_file, SetupReport};
use crate::state::settings::Settings;

const HERDR_HOOK_PY: &str = include_str!("../../assets/setup/herdr/herdr-hook.py");
const EIXO_VIEWER_MOD_JSON: &str = include_str!("../../assets/setup/herdr/eixo_viewer/mod.json");
const EIXO_VIEWER_MAIN_JS: &str = include_str!("../../assets/setup/herdr/eixo_viewer/main.js");
const EIXO_VIEWER_FETCH_PY: &str = include_str!("../../assets/setup/herdr/eixo_viewer/fetch.py");

const HOOK_FILENAME: &str = "herdr-hook.py";
const VIEWER_MOD_NAME: &str = "eixo_viewer";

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

    // 4. Verify runtime prerequisites and validate the installed mod when herdr-app is present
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

        // Idempotent second run succeeds cleanly
        let report2 = setup_herdr(&paths, false).unwrap();
        assert!(report2.warnings.is_empty());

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
        command.arg(script).args(args).envs(env.iter().copied());
        let path = std::env::var("PATH").unwrap_or_default();
        command.env("PATH", format!("{}:{path}", root.display()));
        command.env("XDG_CACHE_HOME", root);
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
}
