use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use wells_test_harness::TestSandbox;

use super::layout_port::{LayoutPort, LayoutView, LayoutWrite};
use super::paths::MigrateEnv;
use super::plan::{Group, ItemStatus, Plan, build_plan};
use super::{ApplyOptions, apply_plan, latest_active_journal, rollback_last};

const TEMPLATE: &str = "---\nname: reviewer\ndescription: Reviews code\ncommand: claude --model opus\n---\n\nReview only what you are given.\n";

struct FakePort {
    revision: u64,
    document: Option<Value>,
    conflicts_left: usize,
}

impl LayoutPort for FakePort {
    fn get(&mut self) -> Result<(u64, Option<Value>), String> {
        Ok((self.revision, self.document.clone()))
    }

    fn update(&mut self, base: u64, document: Value) -> Result<LayoutWrite, String> {
        if self.conflicts_left > 0 {
            self.conflicts_left -= 1;
            self.revision += 1;
            return Ok(LayoutWrite::Conflict);
        }
        if base != self.revision {
            return Ok(LayoutWrite::Conflict);
        }
        self.revision += 1;
        self.document = Some(document);
        Ok(LayoutWrite::Stored(self.revision))
    }
}

impl FakePort {
    fn with_spaces(spaces: Value) -> Self {
        Self {
            revision: 3,
            document: Some(json!({"schema_version": 1, "spaces": spaces})),
            conflicts_left: 0,
        }
    }

    fn view(&mut self) -> LayoutView {
        super::read_layout_view(Some(self))
    }

    fn folders(&self) -> Vec<String> {
        self.document.as_ref().unwrap()["spaces"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["default_cwd"].as_str().map(str::to_owned))
            .collect()
    }
}

struct Fx {
    _sandbox: TestSandbox,
    root: PathBuf,
    env: MigrateEnv,
}

impl Fx {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().to_path_buf();
        let core = root.join("herdr-core");
        let app = root.join("herdr-app");
        fs::create_dir_all(core.join("templates")).unwrap();
        fs::create_dir_all(&app).unwrap();
        fs::write(core.join("templates/reviewer.md"), TEMPLATE).unwrap();
        fs::write(core.join("config.toml"), "notes = true\nshell = [\"nu\"]\n").unwrap();
        fs::write(
            app.join("settings.json"),
            r#"{"font":"Menlo","font_size":15,"zoom":1.1}"#,
        )
        .unwrap();
        fs::write(
            app.join("keys.json"),
            r#"{"global":{"cmd-shift-t":"tab.new","cmd-d":"pane.split:right"}}"#,
        )
        .unwrap();
        fs::write(
            root.join("spaces.json"),
            r#"{"spaces":[{"name":"api","named":true,"folder":"/w/api","tabs":[{"panes":2}]},{"name":"web","folder":"/w/web"}]}"#,
        )
        .unwrap();
        let wells = root.join("wells");
        fs::create_dir_all(&wells).unwrap();
        let lookup_root = root.clone();
        let env = MigrateEnv::from_lookup(
            root.join("state"),
            Some(root.join("spaces.json")),
            move |key| {
                let path = |p: &str| Some(lookup_root.join(p).display().to_string());
                match key {
                    "HOME" => path("home"),
                    "WELLS_HERDR_CORE_DIR" => path("herdr-core"),
                    "WELLS_HERDR_APP_DIR" => path("herdr-app"),
                    "WELLS_TEMPLATES_DIR" => path("wells/templates"),
                    "WELLS_PREFERENCES_PATH" => path("wells/preferences.json"),
                    "WELLS_KEYMAP_PATH" => path("wells/keymap.json"),
                    _ => None,
                }
            },
        )
        .expect("env");
        Self {
            _sandbox: sandbox,
            root,
            env,
        }
    }

    fn wells(&self, rel: &str) -> PathBuf {
        self.root.join("wells").join(rel)
    }

    fn plan(&self, port: &mut FakePort) -> Plan {
        build_plan(&self.env, &port.view(), 42)
    }

    fn herdr_snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        snapshot(&self.root.join("herdr-core"), &mut out);
        snapshot(&self.root.join("herdr-app"), &mut out);
        out.sort();
        out
    }
}

fn snapshot(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            snapshot(&path, out);
        } else {
            out.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
}

fn all_groups(overwrite: bool) -> ApplyOptions {
    ApplyOptions {
        groups: Group::ALL.into_iter().collect(),
        overwrite,
        now_ms: 1_000,
    }
}

#[test]
fn apply_writes_every_group_and_rollback_restores_bytes() {
    let fx = Fx::new();
    fs::write(
        fx.wells("preferences.json"),
        "{\"version\":1,\"preferences\":{\"theme_id\":\"midnight\"}}",
    )
    .unwrap();
    let prefs_before = fs::read(fx.wells("preferences.json")).unwrap();
    let herdr_before = fx.herdr_snapshot();
    let mut port =
        FakePort::with_spaces(json!([{"id": "space-1", "default_cwd": "/w/web", "tabs": []}]));
    let plan = fx.plan(&mut port);
    let report = apply_plan(&plan, &fx.env, &all_groups(false), Some(&mut port));
    assert!(report.failed.is_empty(), "{report:#?}");
    assert_eq!(report.applied.len(), 6, "{:?}", report.applied);
    let template = fs::read_to_string(fx.wells("templates/reviewer.md")).unwrap();
    assert!(template.contains("  - \"opus\""));
    let prefs: Value =
        serde_json::from_slice(&fs::read(fx.wells("preferences.json")).unwrap()).unwrap();
    assert_eq!(prefs["preferences"]["theme_id"], json!("midnight"));
    assert_eq!(prefs["preferences"]["font_family"], json!("Menlo"));
    let keymap: Value =
        serde_json::from_slice(&fs::read(fx.wells("keymap.json")).unwrap()).unwrap();
    assert_eq!(keymap["bindings"]["pane.split_right"], json!("cmd+d"));
    assert_eq!(port.folders(), vec!["/w/web", "/w/api"]);
    assert_eq!(fx.herdr_snapshot(), herdr_before);

    let rolled = rollback_last(&fx.env.wells.state_dir, false, Some(&mut port), 2_000).unwrap();
    assert!(rolled.complete, "{rolled:#?}");
    assert!(!fx.wells("templates/reviewer.md").exists());
    assert!(!fx.wells("keymap.json").exists());
    assert_eq!(
        fs::read(fx.wells("preferences.json")).unwrap(),
        prefs_before
    );
    assert_eq!(port.folders(), vec!["/w/web"]);
    assert_eq!(fx.herdr_snapshot(), herdr_before);
    let again = rollback_last(&fx.env.wells.state_dir, false, Some(&mut port), 3_000);
    assert!(again.unwrap_err().contains("nothing to roll back"));
}

#[test]
fn rollback_keeps_files_changed_after_the_import_unless_forced() {
    let fx = Fx::new();
    let mut port = FakePort::with_spaces(json!([]));
    let plan = fx.plan(&mut port);
    let options = ApplyOptions {
        groups: BTreeSet::from([Group::Templates, Group::Keys]),
        overwrite: false,
        now_ms: 5,
    };
    let report = apply_plan(&plan, &fx.env, &options, None);
    assert_eq!(report.applied.len(), 3);
    fs::write(
        fx.wells("keymap.json"),
        "{\"bindings\":{\"tab.new\":\"cmd+y\"}}",
    )
    .unwrap();
    let first = rollback_last(&fx.env.wells.state_dir, false, None, 6).unwrap();
    assert!(!first.complete);
    assert_eq!(first.kept.len(), 1);
    assert!(fx.wells("keymap.json").exists());
    assert!(!fx.wells("templates/reviewer.md").exists());
    assert!(
        latest_active_journal(&fx.env.wells.state_dir)
            .unwrap()
            .is_some()
    );
    let forced = rollback_last(&fx.env.wells.state_dir, true, None, 7).unwrap();
    assert!(forced.complete);
    assert!(!fx.wells("keymap.json").exists());
}

#[test]
fn conflicts_are_skipped_unless_overwrite_and_overwrite_keeps_a_backup() {
    let fx = Fx::new();
    fs::create_dir_all(fx.wells("templates")).unwrap();
    fs::write(fx.wells("templates/reviewer.md"), "mine\n").unwrap();
    let mut port = FakePort::with_spaces(json!([]));
    let plan = fx.plan(&mut port);
    let item = plan.items.iter().find(|i| i.key == "reviewer").unwrap();
    assert_eq!(item.status, ItemStatus::Conflict);
    let only = |overwrite| ApplyOptions {
        groups: BTreeSet::from([Group::Templates]),
        overwrite,
        now_ms: 9,
    };
    let skipped = apply_plan(&plan, &fx.env, &only(false), None);
    assert!(skipped.applied.is_empty());
    assert!(skipped.journal.is_none());
    assert_eq!(
        fs::read_to_string(fx.wells("templates/reviewer.md")).unwrap(),
        "mine\n"
    );
    let forced = apply_plan(&plan, &fx.env, &only(true), None);
    assert_eq!(forced.applied, vec!["reviewer".to_owned()]);
    assert_ne!(
        fs::read_to_string(fx.wells("templates/reviewer.md")).unwrap(),
        "mine\n"
    );
    rollback_last(&fx.env.wells.state_dir, false, None, 10).unwrap();
    assert_eq!(
        fs::read_to_string(fx.wells("templates/reviewer.md")).unwrap(),
        "mine\n"
    );
}

#[test]
fn spaces_need_the_daemon_and_retry_on_layout_conflicts() {
    let fx = Fx::new();
    let mut port = FakePort::with_spaces(json!([]));
    let plan = fx.plan(&mut port);
    let spaces_only = ApplyOptions {
        groups: BTreeSet::from([Group::Spaces]),
        overwrite: false,
        now_ms: 1,
    };
    let offline = apply_plan(&plan, &fx.env, &spaces_only, None);
    assert_eq!(offline.failed.len(), 2);
    assert!(offline.failed[0].error.contains("daemon"));
    port.conflicts_left = 2;
    let report = apply_plan(&plan, &fx.env, &spaces_only, Some(&mut port));
    assert_eq!(report.applied.len(), 2, "{report:#?}");
    let err = rollback_last(&fx.env.wells.state_dir, false, None, 2).unwrap_err();
    assert!(err.contains("daemon"));
}

#[test]
fn rollback_keeps_spaces_that_have_sessions() {
    let fx = Fx::new();
    let mut port = FakePort::with_spaces(json!([]));
    let plan = fx.plan(&mut port);
    let options = ApplyOptions {
        groups: BTreeSet::from([Group::Spaces]),
        overwrite: false,
        now_ms: 1,
    };
    apply_plan(&plan, &fx.env, &options, Some(&mut port));
    let doc = port.document.as_mut().unwrap();
    doc["spaces"][0]["tabs"][0]["root"]["session_id"] = json!("abc");
    let first = rollback_last(&fx.env.wells.state_dir, true, Some(&mut port), 2).unwrap();
    assert!(!first.complete);
    assert_eq!(port.folders(), vec!["/w/api"]);
    let doc = port.document.as_mut().unwrap();
    doc["spaces"][0]["tabs"][0]["root"]["session_id"] = Value::Null;
    let second = rollback_last(&fx.env.wells.state_dir, false, Some(&mut port), 3).unwrap();
    assert!(second.complete);
    assert!(port.folders().is_empty());
}

#[test]
fn unreadable_preferences_are_never_overwritten() {
    let fx = Fx::new();
    fs::write(fx.wells("preferences.json"), "{ broken").unwrap();
    let mut port = FakePort::with_spaces(json!([]));
    let plan = fx.plan(&mut port);
    let report = apply_plan(&plan, &fx.env, &all_groups(true), Some(&mut port));
    assert!(
        report
            .applied
            .iter()
            .all(|key| !key.starts_with("settings.json"))
    );
    assert_eq!(
        fs::read_to_string(fx.wells("preferences.json")).unwrap(),
        "{ broken"
    );
}

#[test]
fn plan_counts_and_notes_mention_live_terminals() {
    let fx = Fx::new();
    let mut port = FakePort::with_spaces(json!([]));
    let plan = fx.plan(&mut port);
    assert!(plan.notes[0].contains("never migrated"));
    let summary = plan.summary();
    assert_eq!(summary.values().sum::<usize>(), plan.items.len());
    assert_eq!(
        plan.applicable(&Group::ALL.into_iter().collect(), false),
        summary[&ItemStatus::Import]
    );
    assert!(
        plan.items_in(Group::Spaces)[0]
            .reason
            .contains("2 terminals stay running")
    );
}
