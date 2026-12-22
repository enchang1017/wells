use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use wells_test_harness::{FakeApp, FakeRelease, TestSandbox, write_fake_codesign};

const SKILL_0_2_0: &str = include_str!("../../wells-core/tests/fixtures/wells-skill-0.2.0.md");
const HINT: &str =
    "Wells skill is out of date in 1 agent folder: run wells skill sync --only wells";

struct Env {
    sandbox: TestSandbox,
    home: PathBuf,
    fake_bin: PathBuf,
}

impl Env {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let home = sandbox.root_dir().join("home");
        let fake_bin = sandbox.root_dir().join("fake-bin");
        fs::create_dir_all(&home).expect("home");
        write_fake_codesign(&fake_bin).expect("codesign");
        Self {
            sandbox,
            home,
            fake_bin,
        }
    }

    fn config(&self) -> PathBuf {
        self.sandbox.root_dir().join("config")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.sandbox
            .command(env!("CARGO_BIN_EXE_wells"))
            .current_dir(self.sandbox.root_dir())
            .env("PATH", format!("{}:/usr/bin:/bin", self.fake_bin.display()))
            .env("HOME", &self.home)
            .env("WELLS_SKILLS_DIR", self.sandbox.root_dir().join("personal"))
            .env("WELLS_CONFIG_DIR", self.config())
            .env(
                "WELLS_APP_DIR",
                self.sandbox.root_dir().join("Applications"),
            )
            .env(
                "WELLS_PREFERENCES_PATH",
                self.config().join("preferences.json"),
            )
            .args(args)
            .output()
            .expect("run wells")
    }

    fn skill(&self, args: &[&str]) -> Output {
        let mut full = vec!["skill"];
        full.extend_from_slice(args);
        self.run(&full)
    }

    fn status(&self) -> Value {
        let out = self.skill(&["status", "--json"]);
        assert!(out.status.success(), "{}", stderr(&out));
        serde_json::from_slice(&out.stdout).expect("status json")
    }

    fn claude_wells(&self) -> PathBuf {
        self.home.join(".claude/skills/wells")
    }

    fn plant_legacy(&self) {
        let dir = self.claude_wells();
        fs::create_dir_all(&dir).expect("dir");
        fs::write(dir.join("SKILL.md"), SKILL_0_2_0).expect("legacy");
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn claude_status(status: &Value) -> &str {
    status["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .find(|t| t["target"] == "claude")
        .and_then(|t| t["status"].as_str())
        .expect("claude row")
}

fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    collect(dir, dir, &mut out);
    out
}

fn collect(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else {
            let rel = path.strip_prefix(root).expect("rel").display().to_string();
            out.insert(rel, fs::read(&path).expect("read"));
        }
    }
}

#[test]
fn legacy_single_file_install_is_outdated_then_synced_with_references() {
    let env = Env::new();
    env.plant_legacy();
    assert_eq!(claude_status(&env.status()), "outdated");
    let text = env.skill(&["status"]);
    assert!(stdout(&text).contains("installed by an older Wells"));
    assert!(stdout(&text).contains("wells skill sync --only wells"));

    let out = env.skill(&["sync", "--only", "wells"]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    let status = env.status();
    assert!(
        status["targets"]
            .as_array()
            .expect("targets")
            .iter()
            .all(|t| t["status"] == "up_to_date"),
        "{status}"
    );

    let files = tree(&env.claude_wells());
    let all = stdout(&env.skill(&["print", "--all"]));
    let mut skill_files = 0;
    for (rel, bytes) in files.iter().filter(|(rel, _)| rel.ends_with(".md")) {
        let text = String::from_utf8(bytes.clone()).expect("utf8");
        assert!(all.contains(&text), "print --all misses {rel}");
        let one = env.skill(&["print", "--file", rel]);
        assert_eq!(one.stdout, *bytes, "{rel}");
        skill_files += 1;
    }
    assert!(files.contains_key("references/api.md"));
    assert!(files.contains_key("references/workflows.md"));
    assert!(skill_files >= 5);
    assert!(files.contains_key(".wells-managed.json"));
}

#[test]
fn edited_copy_is_skipped_then_backed_up_with_force() {
    let env = Env::new();
    assert!(env.skill(&["sync", "--only", "wells"]).status.success());
    let main = env.claude_wells().join("SKILL.md");
    fs::write(&main, "my notes about wells\n").expect("edit");
    assert_eq!(claude_status(&env.status()), "modified");

    let out = env.skill(&["sync", "--only", "wells"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert_eq!(
        fs::read_to_string(&main).expect("kept"),
        "my notes about wells\n"
    );

    let out = env.skill(&["sync", "--only", "wells", "--force", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let plan: Value = serde_json::from_slice(&out.stdout).expect("plan");
    let backup = plan["items"]
        .as_array()
        .expect("items")
        .iter()
        .find_map(|i| i["result"]["backup"].as_str())
        .expect("backup path");
    assert_eq!(
        fs::read_to_string(Path::new(backup).join("SKILL.md")).expect("backup"),
        "my notes about wells\n"
    );
    assert_eq!(claude_status(&env.status()), "up_to_date");
}

#[test]
fn update_apply_prints_the_skill_hint_without_touching_skill_folders() {
    let env = Env::new();
    let apps = env.sandbox.root_dir().join("Applications");
    fs::create_dir_all(&apps).expect("apps");
    fs::create_dir_all(env.config()).expect("config");
    fs::write(
        env.config().join("preferences.json"),
        r#"{"version":1,"preferences":{"font_size_px":15}}"#,
    )
    .expect("prefs");
    FakeApp::new("0.1.0", "aaa").write(&apps).expect("app");
    let dist = env.sandbox.root_dir().join("dist");
    fs::create_dir_all(&dist).expect("dist");
    FakeRelease::publish(&FakeApp::new("0.2.0", "bbb"), &dist, false).expect("release");
    env.plant_legacy();
    let before = tree(&env.home);

    let dist_arg = dist.to_str().expect("utf8");
    let out = env.run(&["update", "apply", "--package", dist_arg]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(stdout(&out).contains(HINT), "{}", stdout(&out));
    assert_eq!(tree(&env.home), before);
}
