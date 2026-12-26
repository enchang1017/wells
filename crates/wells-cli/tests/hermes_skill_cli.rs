use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use wells_test_harness::TestSandbox;

struct Env {
    sandbox: TestSandbox,
    home: PathBuf,
    root: PathBuf,
}

impl Env {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let home = sandbox.root_dir().join("home");
        let root = sandbox.hermes_root();
        for dir in [
            home.join(".hermes/skills"),
            root.join("skills"),
            root.join("profiles/dev/skills"),
            root.join("profiles/other/skills"),
        ] {
            fs::create_dir_all(dir).expect("dirs");
        }
        Self {
            sandbox,
            home,
            root,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.sandbox
            .command(env!("CARGO_BIN_EXE_wells"))
            .current_dir(self.sandbox.root_dir())
            .env("HOME", &self.home)
            .env("HERMES_HOME", self.root.join("profiles/other"))
            .env("WELLS_CONFIG_DIR", self.sandbox.root_dir().join("config"))
            .env("WELLS_SKILLS_DIR", self.sandbox.root_dir().join("personal"))
            .arg("skill")
            .args(args)
            .output()
            .expect("run wells skill")
    }

    fn dev(&self, action: &str, extra: &[&str]) -> (i32, String) {
        let mut args = vec![action, "--target", "hermes", "--hermes-profile", "dev"];
        args.extend_from_slice(extra);
        let out = self.run(&args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.code().unwrap_or(-1), text)
    }

    fn status(&self) -> Value {
        let (code, text) = self.dev("status", &["--json"]);
        assert_eq!(code, 0, "{text}");
        let doc: Value = serde_json::from_str(&text).expect("status json");
        doc["targets"][0].clone()
    }

    fn skill(&self) -> PathBuf {
        self.root.join("profiles/dev/skills/wells")
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                out.insert(path.clone(), Vec::new());
                pending.push(path);
            } else {
                out.insert(path.clone(), fs::read(&path).expect("read"));
            }
        }
    }
    out
}

#[test]
fn hermes_target_needs_an_explicit_existing_profile() {
    let env = Env::new();
    let before = tree(env.sandbox.root_dir());
    for (args, needle) in [
        (
            vec!["sync", "--target", "hermes"],
            "needs --hermes-profile <name>",
        ),
        (
            vec!["sync", "--target", "hermes", "--hermes-profile", "../dev"],
            "not a valid Hermes profile name",
        ),
        (
            vec!["sync", "--target", "hermes", "--hermes-profile", "ghost"],
            "Hermes profile `ghost`",
        ),
        (
            vec!["sync", "--hermes-profile", "dev"],
            "need --target hermes",
        ),
        (vec!["install", "--target", "hermes"], "wells skill sync"),
        (
            vec![
                "sync",
                "--target",
                "hermes",
                "--hermes-profile",
                "dev",
                "--only",
                "deploy",
            ],
            "only the built-in `wells` skill",
        ),
    ] {
        let out = env.run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(needle), "{args:?}: {stderr}");
    }
    assert_eq!(tree(env.sandbox.root_dir()), before);
}

#[test]
fn dry_run_then_sync_then_uninstall_touch_only_the_named_profile() {
    let env = Env::new();
    let before = tree(env.sandbox.root_dir());
    let (code, text) = env.dev("sync", &["--only", "wells", "--dry-run"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("plan (dry run, nothing written)"), "{text}");
    assert!(text.contains("(+ references/hermes.md)"), "{text}");
    assert!(text.contains("hermes -p dev curator lock wells"), "{text}");
    assert_eq!(tree(env.sandbox.root_dir()), before);
    assert_eq!(env.status()["status"], "missing");

    let hermes_before = tree(&env.root);
    let home_before = tree(&env.home);
    let (code, text) = env.dev("sync", &["--only", "wells"]);
    assert_eq!(code, 0, "{text}");
    assert!(env.skill().join("references/hermes.md").is_file());
    assert!(env.skill().join("references/external-callers.md").is_file());
    let row = env.status();
    assert_eq!(row["status"], "up_to_date");
    assert_eq!(row["profile"], "dev");
    let outside: BTreeMap<_, _> = tree(&env.root)
        .into_iter()
        .filter(|(path, _)| !path.starts_with(env.skill()))
        .collect();
    assert_eq!(outside, hermes_before);
    assert_eq!(tree(&env.home), home_before);

    let (code, text) = env.dev("uninstall", &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(tree(&env.root), hermes_before);
}

#[test]
fn conflicts_and_edits_are_protected() {
    let env = Env::new();
    let clash = env
        .root
        .join("profiles/dev/skills/software-development/wells");
    write(
        &clash.join("SKILL.md"),
        "---\nname: wells\ndescription: mine\n---\n\nBody\n",
    );
    let (code, text) = env.dev("sync", &["--force"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("blocked"), "{text}");
    assert_eq!(env.status()["status"], "blocked");
    assert!(!env.skill().exists());
    fs::remove_dir_all(&clash).expect("remove clash");

    write(&env.skill().join("SKILL.md"), "handwritten");
    let (code, text) = env.dev("sync", &["--force"]);
    assert_eq!(code, 1, "{text}");
    assert_eq!(env.status()["status"], "unmanaged");
    assert_eq!(tree(&env.skill()).len(), 1);
    fs::remove_dir_all(env.skill()).expect("remove handwritten");

    assert_eq!(env.dev("sync", &[]).0, 0);
    write(&env.skill().join("SKILL.md"), "edited");
    assert_eq!(env.status()["status"], "modified");
    assert_eq!(env.dev("sync", &[]).0, 1);
    let (code, text) = env.dev("uninstall", &[]);
    assert_eq!(code, 1, "{text}");
    assert_eq!(
        fs::read_to_string(env.skill().join("SKILL.md")).expect("read"),
        "edited"
    );
    let (code, text) = env.dev("sync", &["--force"]);
    assert_eq!(code, 0, "{text}");
    let backups = tree(&env.sandbox.state_dir().join("skills/backups"));
    assert!(backups.values().any(|bytes| bytes == b"edited"));
    assert_eq!(env.status()["status"], "up_to_date");
}
