use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::builtin::{HERMES_REFERENCE, WELLS_FILES};
use super::hermes_scan::{declared_name, find_name_clash};
use super::test_support::{Fixture, write, write_skill};
use super::*;

type ClashSetup<'a> = (&'a str, &'a dyn Fn(&Path), &'a str);

const LEGACY_SKILL: &str = include_str!("../../tests/fixtures/wells-skill-0.2.0.md");

struct Hermes {
    fx: Fixture,
    root: PathBuf,
}

impl Hermes {
    fn new(label: &str) -> Self {
        let fx = Fixture::new(&format!("hermes-{label}"));
        let root = fx.root().canonicalize().expect("root").join("hermes-root");
        for dir in ["skills", "profiles/dev/skills", "profiles/other/skills"] {
            fs::create_dir_all(root.join(dir)).expect("profile dirs");
        }
        Self { fx, root }
    }

    fn dev(&self) -> HermesTarget {
        resolve_hermes_profile(&self.root, "dev").expect("dev profile")
    }

    fn sync(&self, force: bool, dry_run: bool) -> HermesOutcome {
        run_hermes_sync(&self.fx.env, &self.dev(), force, dry_run).expect("sync")
    }

    fn action(&self) -> Action {
        let plan = plan_hermes_sync(&self.fx.env, &self.dev(), false).expect("plan");
        assert_eq!(plan.items.len(), 1);
        plan.items[0].action
    }

    fn skill(&self, rel: &str) -> PathBuf {
        self.dev().skill_dir().join(rel)
    }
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
fn profile_names_map_to_the_root_or_a_named_folder() {
    let h = Hermes::new("resolve");
    let default = resolve_hermes_profile(&h.root, "default").expect("default");
    assert_eq!(default.skills_dir, h.root.join("skills"));
    let dev = h.dev();
    assert_eq!(dev.profile_dir, h.root.join("profiles/dev"));
    assert_eq!(dev.skill_dir(), h.root.join("profiles/dev/skills/wells"));
    assert_eq!(
        default_hermes_root(Path::new("/h")),
        PathBuf::from("/h/.hermes")
    );
}

#[test]
fn invalid_profile_names_are_refused() {
    let h = Hermes::new("names");
    let long = "a".repeat(65);
    for bad in [
        "", "Dev", "-dev", "_dev", "../dev", "dev/x", ".", "a b", "dév", &long,
    ] {
        let err = resolve_hermes_profile(&h.root, bad).expect_err(bad);
        assert!(err.contains("not a valid Hermes profile name"), "{err}");
    }
    let ok = "a".repeat(64);
    fs::create_dir_all(h.root.join("profiles").join(&ok).join("skills")).expect("dir");
    fs::create_dir_all(h.root.join("profiles/0_a-b/skills")).expect("dir");
    assert!(resolve_hermes_profile(&h.root, &ok).is_ok());
    assert!(resolve_hermes_profile(&h.root, "0_a-b").is_ok());
}

#[test]
fn missing_root_profile_or_skills_folder_is_refused_and_not_created() {
    let h = Hermes::new("missing");
    let err = resolve_hermes_profile(&h.root.join("nope"), "dev").expect_err("root");
    assert!(err.contains("cannot open the Hermes folder"), "{err}");
    let err = resolve_hermes_profile(&h.root, "ghost").expect_err("profile");
    assert!(err.contains("Hermes profile `ghost`"), "{err}");
    assert!(!h.root.join("profiles/ghost").exists());
    fs::create_dir_all(h.root.join("profiles/bare")).expect("bare");
    let err = resolve_hermes_profile(&h.root, "bare").expect_err("skills");
    assert!(err.contains("skills folder"), "{err}");
    assert!(!h.root.join("profiles/bare/skills").exists());
    write(&h.root.join("profiles/file/skills"), "not a folder");
    let err = resolve_hermes_profile(&h.root, "file").expect_err("file");
    assert!(err.contains("is not a folder"), "{err}");
}

#[test]
fn links_out_of_the_root_or_into_another_profile_are_refused() {
    let h = Hermes::new("links");
    let outside = h.fx.root().join("outside/skills");
    fs::create_dir_all(&outside).expect("outside");
    symlink(h.fx.root().join("outside"), h.root.join("profiles/escape")).expect("link");
    symlink(h.root.join("profiles/other"), h.root.join("profiles/alias")).expect("link");
    fs::create_dir_all(h.root.join("profiles/half")).expect("half");
    symlink(&outside, h.root.join("profiles/half/skills")).expect("link");
    for name in ["escape", "alias", "half"] {
        let err = resolve_hermes_profile(&h.root, name).expect_err(name);
        assert!(err.contains("not through a link"), "{err}");
    }
}

#[test]
fn hermes_is_never_part_of_the_default_targets() {
    assert!(!TargetId::ALL.contains(&TargetId::Hermes));
    assert_eq!(TargetId::parse("hermes"), None);
    assert!(!SkillsConfig::default().target_enabled(TargetId::Hermes));
    let h = Hermes::new("isolated");
    let home_skills = h.fx.env.home.join(".hermes/skills");
    fs::create_dir_all(&home_skills).expect("hermes home");
    let config = SkillsConfig::default().with_target(TargetId::Hermes, true);
    save_config(&h.fx.env.config_path, &config).expect("config");
    let named = SyncRequest {
        filter: PlacementFilter {
            targets: [TargetId::Hermes].into_iter().collect(),
            ..PlacementFilter::default()
        },
        ..SyncRequest::default()
    };
    let outcome = run_sync(&h.fx.env, &named).expect("named sync");
    assert!(outcome.plan.items.is_empty());
    run_sync(&h.fx.env, &SyncRequest::default()).expect("sync all");
    assert_eq!(fs::read_dir(&home_skills).expect("read").count(), 0);
}

#[test]
fn ordinary_sync_leaves_the_hermes_copy_alone() {
    let h = Hermes::new("coexist");
    h.sync(false, false);
    let before = tree(&h.root);
    let config = SkillsConfig::default().with_enabled("wells", false);
    save_config(&h.fx.env.config_path, &config).expect("config");
    run_sync(&h.fx.env, &SyncRequest::default()).expect("sync all");
    assert_eq!(tree(&h.root), before);
    assert_eq!(h.action(), Action::Unchanged);
}

#[test]
fn dry_run_writes_nothing_anywhere() {
    let h = Hermes::new("dry");
    let before = tree(h.fx.root());
    let outcome = h.sync(false, true);
    assert_eq!(outcome.plan.summary(), "1 create");
    assert!(outcome.report.is_none());
    run_hermes_uninstall(&h.fx.env, &h.dev(), true).expect("dry uninstall");
    assert_eq!(tree(h.fx.root()), before);
}

#[test]
fn sync_writes_the_shared_tree_plus_the_hermes_reference_to_one_profile() {
    let h = Hermes::new("write");
    h.sync(false, false);
    for (rel, bytes) in WELLS_FILES {
        assert_eq!(fs::read(h.skill(rel)).expect("file"), *bytes, "{rel}");
    }
    assert!(h.skill(HERMES_REFERENCE).is_file());
    assert!(h.skill(MARKER_FILE).is_file());
    let written: Vec<PathBuf> = tree(&h.root)
        .into_keys()
        .filter(|p| p.is_file() && !p.starts_with(h.dev().skill_dir()))
        .collect();
    assert!(written.is_empty(), "{written:?}");
    assert_eq!(h.action(), Action::Unchanged);
}

#[test]
fn only_hermes_receives_the_hermes_reference() {
    let h = Hermes::new("reference");
    run_sync(&h.fx.env, &SyncRequest::default()).expect("sync all");
    for target in TargetId::ALL {
        let dir = h.fx.env.global_root(target).join("wells");
        assert!(dir.join("SKILL.md").is_file());
        assert!(!dir.join(HERMES_REFERENCE).exists(), "{target}");
    }
}

#[test]
fn profiles_are_tracked_separately() {
    let h = Hermes::new("two");
    h.sync(false, false);
    let other = resolve_hermes_profile(&h.root, "other").expect("other");
    run_hermes_sync(&h.fx.env, &other, false, false).expect("other sync");
    run_hermes_uninstall(&h.fx.env, &other, false).expect("other uninstall");
    assert!(!other.skill_dir().exists());
    assert_eq!(h.action(), Action::Unchanged);
}

#[test]
fn outdated_copy_is_updated_and_stale_files_are_dropped() {
    let h = Hermes::new("update");
    h.sync(false, false);
    let path = h.fx.env.ledger_path();
    let mut ledger = load_ledger(&path).expect("ledger");
    let old = "old reference";
    write(&h.skill("references/old.md"), old);
    ledger.entries[0].files.insert(
        "references/old.md".to_owned(),
        crate::osc_recovery::sha256_hex(old.as_bytes()),
    );
    ledger.entries[0].tree_sha256 = "previous".to_owned();
    save_ledger(&path, &ledger).expect("save");
    assert_eq!(h.action(), Action::Update);
    h.sync(false, false);
    assert!(!h.skill("references/old.md").exists());
    assert_eq!(h.action(), Action::Unchanged);
}

#[test]
fn edited_copy_is_skipped_until_forced_with_a_backup() {
    let h = Hermes::new("edited");
    h.sync(false, false);
    write(&h.skill("SKILL.md"), "my edit");
    let outcome = h.sync(false, false);
    assert_eq!(outcome.plan.items[0].label(), "skip");
    assert_eq!(
        fs::read_to_string(h.skill("SKILL.md")).expect("read"),
        "my edit"
    );
    let report = h.sync(true, false).report.expect("report");
    let backup = report.results[0].backup.clone().expect("backup");
    assert!(backup.starts_with(h.fx.env.backups_dir()));
    assert_eq!(
        fs::read_to_string(backup.join("SKILL.md")).expect("backup"),
        "my edit"
    );
    assert_eq!(h.action(), Action::Unchanged);
}

#[test]
fn handwritten_or_legacy_copy_is_a_conflict_even_with_force() {
    for text in ["---\nname: wells\n---\nmine\n", LEGACY_SKILL] {
        let h = Hermes::new("handwritten");
        write(&h.skill("SKILL.md"), text);
        let before = tree(&h.root);
        for force in [false, true] {
            let outcome = h.sync(force, false);
            assert_eq!(outcome.plan.items[0].action, Action::Unmanaged);
            assert!(outcome.plan.needs_attention());
        }
        run_hermes_uninstall(&h.fx.env, &h.dev(), false).expect("uninstall");
        assert_eq!(tree(&h.root), before);
    }
}

#[test]
fn linked_skill_folder_is_a_conflict() {
    let h = Hermes::new("linked");
    let elsewhere = h.fx.root().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("dir");
    symlink(&elsewhere, h.dev().skill_dir()).expect("link");
    h.sync(true, false);
    assert_eq!(h.action(), Action::Unmanaged);
    assert_eq!(fs::read_dir(&elsewhere).expect("read").count(), 0);
}

#[test]
fn same_name_elsewhere_in_the_profile_blocks_sync_even_with_force() {
    let bundled = |skills: &Path| write(&skills.join(".bundled_manifest"), "a:1\nwells:abc\n");
    let hub = |skills: &Path| {
        write(
            &skills.join(".hub/lock.json"),
            r#"{"version":1,"installed":{"wells":{"source":"github"}}}"#,
        );
    };
    let category = |skills: &Path| {
        write_skill(&skills.join("software-development/wells"), "wells", "d");
    };
    let renamed = |skills: &Path| write_skill(&skills.join("terminal-helper"), "wells", "d");
    let setups: [ClashSetup; 4] = [
        ("bundled", &bundled, "bundled skill"),
        ("hub", &hub, "Hermes hub"),
        ("category", &category, "software-development/wells"),
        ("renamed", &renamed, "terminal-helper"),
    ];
    for (label, setup, needle) in setups {
        let h = Hermes::new(label);
        setup(&h.dev().skills_dir);
        let before = tree(&h.root);
        let outcome = h.sync(true, false);
        let item = &outcome.plan.items[0];
        assert_eq!(item.action, Action::Blocked, "{label}");
        let reason = item.reason.as_deref().unwrap_or_default();
        assert!(reason.contains(needle), "{label}: {reason}");
        assert_eq!(tree(&h.root), before, "{label}");
    }
}

#[test]
fn clash_scan_ignores_folders_hermes_does_not_index() {
    let h = Hermes::new("ignored");
    let skills = h.dev().skills_dir;
    write_skill(&skills.join(".archive/wells"), "wells", "d");
    write_skill(&skills.join("notes"), "notes", "d");
    write_skill(&skills.join("notes/templates/wells"), "wells", "d");
    write(&skills.join(".bundled_manifest"), "wells-helper:1\nnotes\n");
    write(
        &skills.join(".hub/lock.json"),
        r#"{"installed":{"other":{"identifier":"me/wells"}}}"#,
    );
    assert_eq!(find_name_clash(&skills, "wells"), Ok(None));
}

#[test]
fn clash_scan_follows_links_and_stops_on_loops() {
    let h = Hermes::new("loop");
    let skills = h.dev().skills_dir;
    symlink(&skills, skills.join("again")).expect("loop");
    symlink(h.root.join("gone"), skills.join("broken")).expect("broken");
    assert_eq!(find_name_clash(&skills, "other"), Ok(None));
    let shared = h.fx.root().join("shared/pack");
    write_skill(&shared.join("inner"), "wells", "d");
    symlink(&shared, skills.join("pack")).expect("pack");
    let clash = find_name_clash(&skills, "wells").expect("scan");
    assert!(clash.is_some_and(|reason| reason.contains("pack/inner")));
}

#[test]
fn unreadable_hub_state_refuses_instead_of_guessing() {
    let h = Hermes::new("badhub");
    write(&h.dev().skills_dir.join(".hub/lock.json"), "{oops");
    let err = run_hermes_sync(&h.fx.env, &h.dev(), false, false).expect_err("bad hub");
    assert!(err.contains("not valid JSON"), "{err}");
    assert!(!h.dev().skill_dir().exists());
}

#[test]
fn declared_name_matches_the_hermes_frontmatter_rules() {
    for (text, want) in [
        ("---\nname: wells\n---\n", Some("wells")),
        ("\u{feff}---\r\nname: \"wells\"\r\n---\r\n", Some("wells")),
        ("\n---\nname: 'wells' # mine\n---\n", Some("wells")),
        ("---\ndescription: x\n---\nname: wells\n", None),
        ("name: wells\n", None),
        ("---\nname:\n---\n", None),
    ] {
        assert_eq!(declared_name(text).as_deref(), want, "{text:?}");
    }
}

#[test]
fn uninstall_removes_only_an_unedited_managed_copy() {
    let h = Hermes::new("uninstall");
    let before = tree(&h.root);
    let nothing = run_hermes_uninstall(&h.fx.env, &h.dev(), false).expect("nothing");
    assert!(nothing.plan.items.is_empty());
    h.sync(false, false);
    run_hermes_uninstall(&h.fx.env, &h.dev(), false).expect("uninstall");
    assert_eq!(tree(&h.root), before);
    let ledger = load_ledger(&h.fx.env.ledger_path()).expect("ledger");
    assert!(ledger.entries.is_empty());

    h.sync(false, false);
    write(&h.skill("SKILL.md"), "my edit");
    let kept = run_hermes_uninstall(&h.fx.env, &h.dev(), false).expect("kept");
    assert_eq!(kept.plan.items[0].action, Action::Keep);
    assert!(kept.plan.needs_attention());
    assert!(h.skill("references/api.md").is_file());
}

#[test]
fn uninstall_keeps_files_the_person_added_and_says_so() {
    let h = Hermes::new("extra");
    h.sync(false, false);
    write(&h.skill("notes.md"), "mine");
    let outcome = run_hermes_uninstall(&h.fx.env, &h.dev(), false).expect("uninstall");
    let report = outcome.report.expect("report");
    assert!(report.warnings.iter().any(|w| w.contains("left in place")));
    assert!(h.skill("notes.md").is_file());
    assert!(!h.skill("SKILL.md").exists());
}

#[test]
fn a_folder_shared_with_another_agent_is_refused() {
    let h = Hermes::new("shared");
    let agents = h.fx.env.global_root(TargetId::Agents);
    fs::create_dir_all(&agents).expect("agents");
    let root = agents.parent().expect("parent");
    let target = resolve_hermes_profile(root, "default").expect("target");
    let err = run_hermes_sync(&h.fx.env, &target, false, false).expect_err("shared");
    assert!(err.contains("already belongs to another agent"), "{err}");
}

#[test]
fn written_skill_passes_the_hermes_frontmatter_rules() {
    let h = Hermes::new("frontmatter");
    h.sync(false, false);
    let text = fs::read_to_string(h.skill("SKILL.md")).expect("skill");
    assert!(text.starts_with("---\n"));
    let fm = parse_frontmatter(&text, "wells").expect("frontmatter");
    assert!((1..=1024).contains(&fm.description.chars().count()));
    assert!(fm.description.contains("outside Wells"));
    let body = text.splitn(3, "---\n").nth(2).expect("body");
    assert!(!body.trim().is_empty());
}
