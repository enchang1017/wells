use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use wells_test_harness::TestSandbox;

const TARGETS: [&str; 4] = [
    ".agents/skills",
    ".claude/skills",
    ".codex/skills",
    ".gemini/antigravity/skills",
];

struct Env {
    sandbox: TestSandbox,
    home: PathBuf,
    work: PathBuf,
}

impl Env {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let home = sandbox.root_dir().join("home");
        let work = sandbox.root_dir().join("work");
        fs::create_dir_all(&home).expect("home");
        fs::create_dir_all(&work).expect("work");
        Self {
            sandbox,
            home,
            work,
        }
    }

    fn personal(&self) -> PathBuf {
        self.sandbox.root_dir().join("personal")
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        self.sandbox
            .command(env!("CARGO_BIN_EXE_wells"))
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("WELLS_SKILLS_DIR", self.personal())
            .env("WELLS_CONFIG_DIR", self.sandbox.root_dir().join("config"))
            .arg("skill")
            .args(args)
            .output()
            .expect("run wells skill")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.work, args)
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.run(args);
        let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
            panic!(
                "{args:?} gave invalid JSON ({err}): {}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap_or(-1), value)
    }

    fn skill_folder(&self, name: &str, description: &str) -> PathBuf {
        let dir = self.sandbox.root_dir().join("incoming").join(name);
        write(
            &dir.join("SKILL.md"),
            &format!("---\nname: {name}\ndescription: {description}\n---\n\nBody\n"),
        );
        dir
    }

    fn global(&self, target: &str, name: &str) -> PathBuf {
        self.home.join(target).join(name)
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}

fn labels(plan: &Value, name: &str) -> Vec<String> {
    plan["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|i| i["name"] == name)
        .map(|i| i["label"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn label_for(plan: &Value, name: &str, target: &str) -> String {
    plan["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["name"] == name && i["target"] == target)
        .and_then(|i| i["label"].as_str())
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn add_and_sync_write_every_target_then_stay_unchanged() {
    let env = Env::new();
    let folder = env.skill_folder("pr-checklist", "Checklist for PRs");
    write(&folder.join("references/style.md"), "style");
    let out = env.run(&["add", folder.to_str().expect("utf8")]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        env.personal()
            .join("pr-checklist/references/style.md")
            .exists()
    );
    for target in TARGETS {
        let dir = env.global(target, "pr-checklist");
        assert!(dir.join("references/style.md").exists(), "{target}");
        let marker: Value =
            serde_json::from_slice(&fs::read(dir.join(".wells-managed.json")).expect("marker"))
                .expect("json");
        assert_eq!(marker["managed_by"], "wells");
        assert_eq!(marker["scope"], "personal");
    }
    let ledger: Value = serde_json::from_slice(
        &fs::read(env.sandbox.state_dir().join("skills/ledger.json")).expect("ledger"),
    )
    .expect("ledger json");
    assert_eq!(ledger["entries"].as_array().expect("entries").len(), 4);
    let (code, plan) = env.json(&["sync", "--json"]);
    assert_eq!(code, 0);
    assert!(
        labels(&plan, "pr-checklist")
            .iter()
            .all(|l| l == "unchanged")
    );
    assert!(labels(&plan, "wells").iter().all(|l| l == "create"));
    let (code, again) = env.json(&["sync", "--json"]);
    assert_eq!(code, 0);
    assert!(
        again["items"]
            .as_array()
            .expect("items")
            .iter()
            .all(|i| i["label"] == "unchanged")
    );
    let (_, listing) = env.json(&["ls", "--json"]);
    let row = listing["skills"]
        .as_array()
        .expect("skills")
        .iter()
        .find(|s| s["name"] == "pr-checklist")
        .expect("row");
    assert_eq!(row["targets"]["claude"]["status"], "synced");
}

#[test]
fn handwritten_skill_survives_force_and_edits_are_backed_up() {
    let env = Env::new();
    let folder = env.skill_folder("review", "Review helper");
    let hand = env.global(".claude/skills", "review");
    write(&hand.join("SKILL.md"), "my own review skill");
    let notes = env.skill_folder("notes", "Notes v1");
    for f in [&folder, &notes] {
        assert!(
            env.run(&["add", f.to_str().expect("utf8"), "--no-sync"])
                .status
                .success()
        );
    }
    let (code, plan) = env.json(&["sync", "--force", "--json"]);
    assert_eq!(code, 1, "a conflict needs attention");
    assert_eq!(label_for(&plan, "review", "claude"), "conflict");
    assert_eq!(
        fs::read_to_string(hand.join("SKILL.md")).expect("hand"),
        "my own review skill"
    );
    assert!(!hand.join(".wells-managed.json").exists());

    let copy = env.global(".codex/skills", "notes").join("SKILL.md");
    write(&copy, "edited by hand");
    write(
        &env.personal().join("notes/SKILL.md"),
        "---\nname: notes\ndescription: Notes v2\n---\n",
    );
    let (code, plan) = env.json(&["sync", "--only", "notes", "--json"]);
    assert_eq!(code, 1);
    assert_eq!(label_for(&plan, "notes", "codex"), "skip");
    assert_eq!(label_for(&plan, "notes", "claude"), "update");
    assert_eq!(fs::read_to_string(&copy).expect("kept"), "edited by hand");
    let (code, plan) = env.json(&["sync", "--only", "notes", "--force", "--json"]);
    assert_eq!(code, 0);
    let item = plan["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["target"] == "codex")
        .expect("codex");
    let backup = PathBuf::from(item["result"]["backup"].as_str().expect("backup"));
    assert_eq!(
        fs::read_to_string(backup.join("SKILL.md")).expect("backup"),
        "edited by hand"
    );
    assert!(fs::read_to_string(&copy).expect("new").contains("Notes v2"));
}

#[test]
fn disable_removes_clean_copies_and_keeps_edited_ones() {
    let env = Env::new();
    let folder = env.skill_folder("helper", "Helper");
    assert!(
        env.run(&["add", folder.to_str().expect("utf8")])
            .status
            .success()
    );
    write(
        &env.global(".claude/skills", "helper").join("SKILL.md"),
        "edited",
    );
    assert!(env.run(&["disable", "helper"]).status.success());
    let (code, plan) = env.json(&["sync", "--json"]);
    assert_eq!(code, 1, "kept copy needs attention");
    assert_eq!(label_for(&plan, "helper", "claude"), "keep");
    assert_eq!(label_for(&plan, "helper", "codex"), "remove");
    assert!(
        env.global(".claude/skills", "helper")
            .join("SKILL.md")
            .exists()
    );
    assert!(!env.global(".codex/skills", "helper").exists());
    assert!(env.personal().join("helper").exists(), "source stays");
}

#[test]
fn project_skill_needs_trust_writes_only_project_roots_and_reblocks_on_change() {
    let env = Env::new();
    let repo = env.sandbox.root_dir().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    let init = env
        .sandbox
        .git_command(&repo)
        .expect("git")
        .args(["init", "-q"])
        .status()
        .expect("git init");
    assert!(init.success());
    write(
        &repo.join(".wells/skills/deploy-runbook/SKILL.md"),
        "---\nname: deploy-runbook\ndescription: Deploy steps\n---\n",
    );
    write(
        &repo.join(".wells/skills/deploy-runbook/scripts/check.sh"),
        "#!/bin/sh\n",
    );
    let out = env.run_in(&repo, &["sync", "--only", "deploy-runbook"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("blocked") && text.contains("wells skill trust deploy-runbook --sha"),
        "{text}"
    );
    let show = env.run_in(&repo, &["show", "deploy-runbook", "--json"]);
    let shown: Value = serde_json::from_slice(&show.stdout).expect("show json");
    let sha = shown["tree_sha256"].as_str().expect("sha")[..10].to_owned();
    assert!(
        !env.run_in(&repo, &["trust", "deploy-runbook", "--sha", &sha[..6]])
            .status
            .success()
    );
    assert!(
        env.run_in(&repo, &["trust", "deploy-runbook", "--sha", &sha])
            .status
            .success()
    );
    let out = env.run_in(&repo, &["sync", "--only", "deploy-runbook"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    for rel in [".claude/skills", ".agents/skills"] {
        assert!(
            repo.join(rel)
                .join("deploy-runbook/scripts/check.sh")
                .exists(),
            "{rel}"
        );
    }
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert!(
        exclude.contains("/.claude/skills/deploy-runbook/"),
        "{exclude}"
    );
    assert!(exclude.contains("/.agents/skills/deploy-runbook/"));
    let status = env
        .sandbox
        .git_command(&repo)
        .expect("git")
        .args(["status", "--porcelain"])
        .output()
        .expect("status");
    assert!(!String::from_utf8_lossy(&status.stdout).contains(".claude"));
    assert!(
        TARGETS
            .iter()
            .all(|t| !env.global(t, "deploy-runbook").exists())
    );
    write(
        &repo.join(".wells/skills/deploy-runbook/scripts/check.sh"),
        "#!/bin/sh\n#",
    );
    let out = env.run_in(&repo, &["sync", "--only", "deploy-runbook"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("changed since you trusted it"));
}

#[test]
fn auto_toggle_only_writes_config() {
    let env = Env::new();
    let config = env.sandbox.root_dir().join("config/skills.json");
    let (code, value) = env.json(&["sync", "--auto", "on", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(value["auto_sync_personal"], true);
    let saved: Value = serde_json::from_slice(&fs::read(&config).expect("config")).expect("json");
    assert_eq!(saved["auto_sync_personal"], true);
    assert!(TARGETS.iter().all(|t| !env.home.join(t).exists()));
    assert!(!env.sandbox.state_dir().join("skills").exists());
    assert!(env.run(&["sync", "--auto", "off"]).status.success());
    let saved: Value = serde_json::from_slice(&fs::read(&config).expect("config")).expect("json");
    assert_eq!(saved["auto_sync_personal"], false);
}

#[test]
fn legacy_wells_skill_is_outdated_then_taken_over() {
    let env = Env::new();
    let printed = env.run(&["print"]);
    assert!(printed.status.success());
    let installed = env.global(".claude/skills", "wells").join("SKILL.md");
    write(
        &installed,
        &String::from_utf8(printed.stdout).expect("utf8"),
    );
    let (_, status) = env.json(&["status", "--target", "claude", "--json"]);
    assert_eq!(status["targets"][0]["status"], "outdated");
    let out = env.run(&["install", "--target", "claude"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (_, status) = env.json(&["status", "--target", "claude", "--json"]);
    assert_eq!(status["targets"][0]["status"], "up_to_date");
    let entries: Vec<String> = fs::read_dir(installed.parent().expect("dir"))
        .expect("read")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    let mut sorted = entries.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec![".wells-managed.json", "SKILL.md"],
        "no leftovers"
    );
}

#[test]
fn reserved_names_are_rejected_on_add() {
    let env = Env::new();
    let folder = env.skill_folder("wells-mine", "Mine");
    let out = env.run(&["add", folder.to_str().expect("utf8")]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("reserved"));
    assert!(!env.personal().join("wells-mine").exists());
}
