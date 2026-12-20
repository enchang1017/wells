//! `wells migrate herdr` / `wells migrate rollback` across processes (F51, ADR-0045): a dry run
//! writes nothing, apply and rollback restore every file byte for byte and remove imported
//! Spaces from a sandbox daemon, conflicts survive until `--overwrite`, and Herdr's own
//! directories hash the same before and after.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use wells_core::migrate::{DaemonLayoutPort, LayoutPort, LayoutWrite};
use wells_test_harness::TestSandbox;

const TEMPLATE: &str = "---\nname: reviewer\ndescription: Reviews code\ncommand: claude --model opus\n---\n\nReview only what you are given.\n";
const PREFS: &str = "{\n  \"version\": 1,\n  \"preferences\": { \"theme_id\": \"midnight\" }\n}\n";
const KEYMAP: &str = "{\"version\":1,\"bindings\":{\"tab.close\":\"cmd+shift+w\"}}\n";

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

struct Fx {
    sandbox: TestSandbox,
}

impl Fx {
    fn new() -> Self {
        let fx = Self {
            sandbox: TestSandbox::new().expect("sandbox"),
        };
        let core = fx.path("herdr-core");
        let app = fx.path("herdr-app");
        fs::create_dir_all(core.join("templates")).unwrap();
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(fx.path("home")).unwrap();
        fs::write(core.join("templates/reviewer.md"), TEMPLATE).unwrap();
        fs::write(
            core.join("templates/piped.md"),
            "---\ncommand: claude | tee log\n---\nx\n",
        )
        .unwrap();
        fs::write(core.join("config.toml"), "notes = true\nshell = [\"nu\"]\n").unwrap();
        fs::write(
            app.join("settings.json"),
            r#"{"font":"Menlo","font_size":15,"zoom":1.2}"#,
        )
        .unwrap();
        fs::write(
            app.join("keys.json"),
            r#"{"global":{"cmd-d":"pane.split:right","cmd-w":"tab.close","cmd-e":"layout.switch"}}"#,
        )
        .unwrap();
        fs::write(
            fx.path("spaces.json"),
            r#"{"spaces":[{"name":"api","named":true,"folder":"/w/api","tabs":[{"panes":2}]},{"name":"web","named":true,"folder":"/w/web"}]}"#,
        )
        .unwrap();
        fx
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.sandbox.root_dir().join(rel)
    }

    fn wells_cfg(&self, rel: &str) -> PathBuf {
        self.path("wells").join(rel)
    }

    fn command(&self) -> Command {
        let mut cmd = self.sandbox.command(wells_bin());
        cmd.env("HOME", self.path("home"))
            .env("WELLS_CONFIG_DIR", self.path("wells"))
            .env("WELLS_HERDR_CORE_DIR", self.path("herdr-core"))
            .env("WELLS_HERDR_APP_DIR", self.path("herdr-app"))
            .env("WELLS_HERDR_SPACES_JSON", self.path("spaces.json"))
            .env("WELLS_TEMPLATES_DIR", self.wells_cfg("templates"))
            .env("WELLS_PREFERENCES_PATH", self.wells_cfg("preferences.json"))
            .env("WELLS_KEYMAP_PATH", self.wells_cfg("keymap.json"))
            .env_remove("HERDR_APP_HOME");
        cmd
    }

    fn wells(&self, args: &[&str]) -> Output {
        self.command().args(args).output().expect("run wells")
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.wells(args);
        assert!(
            out.status.success(),
            "wells {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("json output")
    }

    fn start_daemon(&mut self) {
        let out = self.wells(&["server", "start", "--json"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let status: Value = serde_json::from_slice(&out.stdout).unwrap();
        self.sandbox
            .track_pgid(status["pid"].as_u64().unwrap() as u32);
    }

    fn stop_daemon(&mut self) {
        let out = self.wells(&["server", "stop", "--json"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        self.sandbox.assert_no_leaks().expect("no leaks");
    }

    fn port(&self) -> DaemonLayoutPort {
        DaemonLayoutPort::connect(self.sandbox.socket_path()).expect("layout port")
    }

    fn herdr_hash(&self) -> u64 {
        let mut files = Vec::new();
        collect(&self.path("herdr-core"), &mut files);
        collect(&self.path("herdr-app"), &mut files);
        collect(&self.path("spaces.json"), &mut files);
        files.sort();
        let mut hasher = DefaultHasher::new();
        files.hash(&mut hasher);
        hasher.finish()
    }
}

fn collect(path: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    if path.is_file() {
        out.push((path.to_path_buf(), fs::read(path).unwrap()));
        return;
    }
    for entry in fs::read_dir(path).unwrap().flatten() {
        collect(&entry.path(), out);
    }
}

fn statuses(plan: &Value) -> Vec<(String, String)> {
    plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["key"].as_str().unwrap().to_owned(),
                item["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn status_of(plan: &Value, key: &str) -> String {
    statuses(plan)
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, s)| s)
        .unwrap_or_else(|| panic!("no {key} in {plan:#}"))
}

#[test]
fn dry_run_writes_nothing_and_reports_every_status() {
    let fx = Fx::new();
    let before = fx.herdr_hash();
    let plan = fx.json(&["migrate", "herdr", "--json"]);
    assert_eq!(plan["mode"], json!("dry_run"));
    assert!(
        plan["notes"][0]
            .as_str()
            .unwrap()
            .contains("never migrated")
    );
    assert_eq!(status_of(&plan, "reviewer"), "import");
    assert_eq!(status_of(&plan, "piped"), "unsupported");
    assert_eq!(status_of(&plan, "config.toml:notes"), "already_present");
    assert_eq!(status_of(&plan, "keys.json:global:cmd-e"), "unsupported");
    let api = plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["key"] == "api")
        .unwrap();
    assert_eq!(api["status"], json!("unsupported"));
    assert!(
        api["reason"]
            .as_str()
            .unwrap()
            .contains("daemon is not running")
    );
    let text = fx.wells(&["migrate", "herdr", "--dry-run"]);
    assert!(text.status.success());
    assert!(String::from_utf8_lossy(&text.stdout).contains("dry run: nothing is written"));
    assert!(!fx.path("wells").exists());
    assert!(!fx.sandbox.state_dir().join("migrate").exists());
    assert_eq!(fx.herdr_hash(), before);
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn layout_folders(fx: &Fx) -> Vec<String> {
    let (_, document) = fx.port().get().unwrap();
    document.unwrap()["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["default_cwd"].as_str().unwrap().to_owned())
        .collect()
}

fn assert_applied(fx: &Fx, applied: &Value) {
    let result = &applied["result"];
    assert_eq!(result["failed"], json!([]), "{applied:#}");
    let keys = strings(&result["applied"]);
    for wanted in ["reviewer", "api", "settings.json:font"] {
        assert!(keys.iter().any(|k| k == wanted), "{wanted} in {keys:?}");
    }
    assert!(!keys.iter().any(|k| k == "web"));
    assert!(
        !keys.iter().any(|k| k == "keys.json:global:cmd-w"),
        "conflict must not be overwritten"
    );
    let template = fs::read_to_string(fx.wells_cfg("templates/reviewer.md")).unwrap();
    assert!(template.contains("  - \"--model\""));
    let prefs = read_json(&fx.wells_cfg("preferences.json"));
    assert_eq!(prefs["preferences"]["theme_id"], json!("midnight"));
    assert_eq!(prefs["preferences"]["font_size_px"], json!(15));
    assert_eq!(layout_folders(fx), vec!["/w/web", "/w/api"]);
}

#[test]
fn apply_then_rollback_restores_files_and_spaces_byte_for_byte() {
    let mut fx = Fx::new();
    fs::create_dir_all(fx.path("wells")).unwrap();
    fs::write(fx.wells_cfg("preferences.json"), PREFS).unwrap();
    fs::write(fx.wells_cfg("keymap.json"), KEYMAP).unwrap();
    let herdr_before = fx.herdr_hash();
    fx.start_daemon();
    let seed = json!({"schema_version": 1, "spaces": [
        {"id": "space-1", "name": "", "default_cwd": "/w/web", "tabs": [{"id": 1, "root": {"kind": "leaf", "pane_id": 1}}]}
    ]});
    let stored = fx.port().update(0, seed.clone());
    assert!(matches!(stored, Ok(LayoutWrite::Stored(1))));

    assert_applied(&fx, &fx.json(&["migrate", "herdr", "--apply", "--json"]));

    let rolled = fx.json(&["migrate", "rollback", "--json"]);
    assert_eq!(rolled["complete"], json!(true), "{rolled:#}");
    let prefs = fs::read_to_string(fx.wells_cfg("preferences.json")).unwrap();
    assert_eq!(prefs, PREFS);
    let keymap = fs::read_to_string(fx.wells_cfg("keymap.json")).unwrap();
    assert_eq!(keymap, KEYMAP);
    assert!(!fx.wells_cfg("templates/reviewer.md").exists());
    let (_, document) = fx.port().get().unwrap();
    assert_eq!(document.unwrap()["spaces"], seed["spaces"]);
    assert_eq!(fx.herdr_hash(), herdr_before);
    let again = fx.wells(&["migrate", "rollback"]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("nothing to roll back"));
    fx.stop_daemon();
}

const ONLY: [&str; 5] = ["migrate", "herdr", "--only", "templates,keys", "--json"];

fn own_template(fx: &Fx) -> String {
    fs::read_to_string(fx.wells_cfg("templates/reviewer.md")).unwrap()
}

#[test]
fn conflicts_are_kept_until_overwrite_and_rollback_brings_them_back() {
    let fx = Fx::new();
    fs::create_dir_all(fx.wells_cfg("templates")).unwrap();
    fs::write(fx.wells_cfg("templates/reviewer.md"), "my own reviewer\n").unwrap();
    fs::write(fx.wells_cfg("keymap.json"), KEYMAP).unwrap();
    let plan = fx.json(&ONLY);
    assert_eq!(status_of(&plan, "reviewer"), "conflict");
    assert_eq!(status_of(&plan, "keys.json:global:cmd-w"), "conflict");
    assert!(
        statuses(&plan)
            .iter()
            .all(|(k, _)| !k.starts_with("settings.json"))
    );

    fx.json(&[&ONLY[..], &["--apply"]].concat());
    assert_eq!(own_template(&fx), "my own reviewer\n");
    let forced = fx.json(&[&ONLY[..], &["--apply", "--overwrite"]].concat());
    let applied = strings(&forced["result"]["applied"]);
    assert!(applied.contains(&"reviewer".to_owned()));
    assert!(applied.contains(&"keys.json:global:cmd-w".to_owned()));
    let keymap = read_json(&fx.wells_cfg("keymap.json"));
    assert_eq!(keymap["bindings"]["tab.close"], json!("cmd+w"));

    fx.json(&["migrate", "rollback", "--json"]);
    assert_eq!(own_template(&fx), "my own reviewer\n");
    let keymap = read_json(&fx.wells_cfg("keymap.json"));
    assert_eq!(keymap["bindings"]["tab.close"], json!("cmd+shift+w"));
    assert_eq!(keymap["bindings"]["pane.split_right"], json!("cmd+d"));
    fx.json(&["migrate", "rollback", "--json"]);
    let restored = fs::read_to_string(fx.wells_cfg("keymap.json")).unwrap();
    assert_eq!(restored, KEYMAP);
}

#[test]
fn spaces_are_refused_when_the_daemon_has_no_shared_layout() {
    let mut fx = Fx::new();
    fx.start_daemon();
    let applied = fx.json(&["migrate", "herdr", "--apply", "--only", "spaces", "--json"]);
    assert_eq!(applied["result"]["applied"], json!([]));
    let reason = applied["items"][0]["reason"].as_str().unwrap();
    assert!(reason.contains("open Wells.app once"), "{reason}");
    assert_eq!(fx.port().get().unwrap(), (0, None));
    fx.stop_daemon();
}
