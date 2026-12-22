use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::test_support::{Fixture, chmod, write, write_skill};
use super::*;

fn sync(fx: &Fixture, filter: PlacementFilter, force: bool, project: Option<&Path>) -> SyncOutcome {
    let request = SyncRequest {
        project_root: project.map(Path::to_path_buf),
        filter,
        force,
        dry_run: false,
    };
    run_sync(&fx.env, &request).expect("sync")
}

fn only(name: &str) -> PlacementFilter {
    PlacementFilter {
        only: [name.to_owned()].into_iter().collect(),
        ..PlacementFilter::default()
    }
}

fn actions(outcome: &SyncOutcome, name: &str) -> Vec<Action> {
    outcome
        .plan
        .items
        .iter()
        .filter(|i| i.name == name)
        .map(|i| i.action)
        .collect()
}

fn claude(fx: &Fixture, name: &str) -> PathBuf {
    fx.env.global_root(TargetId::Claude).join(name)
}

#[test]
fn sync_writes_every_target_with_marker_and_ledger_then_is_unchanged() {
    let fx = Fixture::new("apply-create");
    let dir = fx.personal("notes", "Take notes");
    write(&dir.join("scripts/run.sh"), "#!/bin/sh\n");
    chmod(&dir.join("scripts/run.sh"), 0o755);
    let first = sync(&fx, PlacementFilter::default(), false, None);
    assert_eq!(actions(&first, "notes"), vec![Action::Create; 4]);
    assert_eq!(actions(&first, "wells"), vec![Action::Create; 4]);
    for target in TargetId::ALL {
        let out = fx.env.global_root(target).join("notes");
        assert!(out.join("SKILL.md").exists());
        let marker = Marker::read(&out).expect("marker");
        assert!(marker.is_for("notes"));
        assert_eq!(marker.scope, Scope::Personal);
        let mode = fs::metadata(out.join("scripts/run.sh")).expect("meta");
        assert_ne!(
            std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o111,
            0
        );
    }
    let ledger = load_ledger(&fx.env.ledger_path()).expect("ledger");
    assert_eq!(
        ledger.entries.len(),
        4 * (1 + super::builtin::BUILTIN_SKILLS.len())
    );
    let second = sync(&fx, PlacementFilter::default(), false, None);
    assert!(
        second
            .plan
            .items
            .iter()
            .all(|i| i.action == Action::Unchanged)
    );
}

#[test]
fn update_replaces_changed_files_removes_stale_and_keeps_user_files() {
    let fx = Fixture::new("apply-update");
    let dir = fx.personal("notes", "v1");
    write(&dir.join("old.md"), "old");
    sync(&fx, only("notes"), false, None);
    let out = claude(&fx, "notes");
    write(&out.join("user-added.md"), "mine");
    fs::remove_file(dir.join("old.md")).expect("rm");
    write_skill(&dir, "notes", "v2");
    let next = sync(&fx, only("notes"), false, None);
    assert_eq!(actions(&next, "notes"), vec![Action::Update; 4]);
    assert!(!out.join("old.md").exists());
    assert!(out.join("user-added.md").exists());
    assert!(
        fs::read_to_string(out.join("SKILL.md"))
            .expect("md")
            .contains("v2")
    );
}

#[test]
fn edited_copy_is_skipped_then_backed_up_and_replaced_with_force() {
    let fx = Fixture::new("apply-force");
    let dir = fx.personal("notes", "v1");
    sync(&fx, only("notes"), false, None);
    let out = claude(&fx, "notes");
    write(&out.join("SKILL.md"), "my edit");
    write_skill(&dir, "notes", "v2");
    let skipped = sync(&fx, only("notes"), false, None);
    let claude_item = skipped
        .plan
        .items
        .iter()
        .find(|i| i.target == Some(TargetId::Claude))
        .expect("claude");
    assert_eq!(claude_item.action, Action::Modified);
    assert_eq!(
        fs::read_to_string(out.join("SKILL.md")).expect("kept"),
        "my edit"
    );
    let forced = sync(&fx, only("notes"), true, None);
    let result = forced
        .report
        .expect("report")
        .results
        .into_iter()
        .find(|r| r.item.target == Some(TargetId::Claude))
        .expect("claude result");
    let backup = result.backup.expect("backup path");
    assert_eq!(
        fs::read_to_string(backup.join("SKILL.md")).expect("backup"),
        "my edit"
    );
    assert!(backup.starts_with(fx.env.backups_dir()));
    assert!(
        fs::read_to_string(out.join("SKILL.md"))
            .expect("new")
            .contains("v2")
    );
}

#[test]
fn handwritten_folder_is_never_touched_even_with_force() {
    let fx = Fixture::new("apply-unmanaged");
    fx.personal("review", "mine via wells");
    let hand = claude(&fx, "review");
    write(&hand.join("SKILL.md"), "handwritten");
    write(&hand.join("notes.txt"), "keep");
    for force in [false, true] {
        let outcome = sync(&fx, only("review"), force, None);
        assert!(actions(&outcome, "review").contains(&Action::Unmanaged));
    }
    assert_eq!(
        fs::read_to_string(hand.join("SKILL.md")).expect("md"),
        "handwritten"
    );
    assert!(!hand.join(MARKER_FILE).exists());
    assert!(
        fs::read_dir(fx.env.backups_dir()).is_err(),
        "no backups for unmanaged"
    );
}

#[test]
fn disabling_removes_intact_copies_and_keeps_edited_ones() {
    let fx = Fixture::new("apply-disable");
    fx.personal("notes", "v1");
    sync(&fx, only("notes"), false, None);
    write(&claude(&fx, "notes").join("SKILL.md"), "edited");
    let config = SkillsConfig::default().with_enabled("notes", false);
    save_config(&fx.env.config_path, &config).expect("config");
    let outcome = sync(&fx, only("notes"), true, None);
    let by_target: BTreeMap<TargetId, Action> = outcome
        .plan
        .items
        .iter()
        .map(|i| (i.target.expect("target"), i.action))
        .collect();
    assert_eq!(by_target[&TargetId::Claude], Action::Keep);
    assert_eq!(by_target[&TargetId::Codex], Action::Remove);
    assert!(claude(&fx, "notes").exists());
    assert!(!fx.env.global_root(TargetId::Codex).join("notes").exists());
    let ledger = load_ledger(&fx.env.ledger_path()).expect("ledger");
    assert_eq!(ledger.entries.len(), 1, "only the kept copy stays recorded");
}

#[test]
fn deleted_source_is_removed_but_invalid_source_keeps_copies() {
    let fx = Fixture::new("apply-delete");
    let dir = fx.personal("notes", "v1");
    let other = fx.personal("broken", "v1");
    sync(&fx, PlacementFilter::default(), false, None);
    fs::remove_dir_all(&dir).expect("rm source");
    write(&other.join("SKILL.md"), "no frontmatter");
    let outcome = sync(&fx, PlacementFilter::default(), false, None);
    assert_eq!(actions(&outcome, "notes"), vec![Action::Remove; 4]);
    assert!(actions(&outcome, "broken").is_empty());
    assert!(claude(&fx, "broken").join("SKILL.md").exists());
    assert!(!claude(&fx, "notes").exists());
}

#[test]
fn interrupted_create_is_recomputed_as_modified() {
    let fx = Fixture::new("apply-interrupt");
    fx.personal("notes", "v1");
    let out = claude(&fx, "notes");
    fs::create_dir_all(&out).expect("mkdir");
    let marker = Marker {
        managed_by: "wells".to_owned(),
        name: "notes".to_owned(),
        scope: Scope::Personal,
        source: String::new(),
        version: String::new(),
        tree_sha256: String::new(),
    };
    fs::write(out.join(MARKER_FILE), marker.encode()).expect("marker");
    let dry = run_sync(
        &fx.env,
        &SyncRequest {
            filter: only("notes"),
            dry_run: true,
            ..SyncRequest::default()
        },
    )
    .expect("dry");
    let item = dry
        .plan
        .items
        .iter()
        .find(|i| i.target == Some(TargetId::Claude))
        .expect("claude");
    assert_eq!(item.action, Action::Modified);
    assert!(dry.report.is_none());
}

#[test]
fn dry_run_writes_nothing() {
    let fx = Fixture::new("apply-dry");
    fx.personal("notes", "v1");
    let outcome = run_sync(
        &fx.env,
        &SyncRequest {
            dry_run: true,
            ..SyncRequest::default()
        },
    )
    .expect("dry");
    assert!(
        outcome
            .plan
            .items
            .iter()
            .all(|i| i.action == Action::Create)
    );
    assert!(!fx.env.home.join(".claude").exists());
    assert!(!fx.env.state_dir.exists());
}

#[test]
fn project_skills_are_blocked_until_trusted_and_only_written_to_project_roots() {
    let fx = Fixture::new("apply-project");
    let repo = fx.root().join("repo");
    write_skill(&repo.join(".wells/skills/deploy"), "deploy", "Deploy it");
    let blocked = sync(&fx, only("deploy"), true, Some(&repo));
    assert_eq!(actions(&blocked, "deploy"), vec![Action::Blocked]);
    let source = blocked
        .loaded
        .catalog
        .find("deploy", None)
        .expect("deploy")
        .clone();
    let trust = TrustStore::default().trusted(TrustRecord {
        repo_root: repo.clone(),
        name: "deploy".to_owned(),
        tree_sha256: source.tree_sha256.clone(),
        trusted_at_ms: 1,
    });
    trust.save(&fx.env.trust_path()).expect("trust");
    let synced = sync(&fx, only("deploy"), false, Some(&repo));
    let roots: BTreeSet<PathBuf> = synced.plan.items.iter().map(|i| i.root.clone()).collect();
    let expected: BTreeSet<PathBuf> = TargetId::ALL
        .into_iter()
        .filter_map(|t| project_root_for(&repo, t))
        .collect();
    assert_eq!(roots, expected);
    for root in &expected {
        assert!(root.join("deploy/SKILL.md").exists());
    }
    assert!(!claude(&fx, "deploy").exists());
    write(
        &repo.join(".wells/skills/deploy/SKILL.md"),
        "---\nname: deploy\ndescription: changed\n---\n",
    );
    let changed = sync(&fx, only("deploy"), false, Some(&repo));
    assert_eq!(actions(&changed, "deploy"), vec![Action::Blocked]);
    let reason = changed.plan.items[0].reason.clone().unwrap_or_default();
    assert!(reason.contains("changed since you trusted it"), "{reason}");
    assert!(
        expected.iter().all(|r| r.join("deploy/SKILL.md").exists()),
        "old copies stay"
    );
}

#[test]
fn disabled_targets_are_skipped_and_reported_off() {
    let fx = Fixture::new("apply-targets");
    fx.personal("notes", "v1");
    let config = SkillsConfig::default().with_target(TargetId::Agy, false);
    save_config(&fx.env.config_path, &config).expect("config");
    let outcome = sync(&fx, only("notes"), false, None);
    assert!(
        outcome
            .plan
            .items
            .iter()
            .all(|i| i.target != Some(TargetId::Agy))
    );
    assert!(!fx.env.global_root(TargetId::Agy).join("notes").exists());
}

#[test]
fn auto_sync_request_is_personal_only_and_never_forced() {
    let fx = Fixture::new("apply-auto");
    fx.personal("notes", "v1");
    let repo = fx.root().join("repo");
    write_skill(&repo.join(".wells/skills/notes"), "notes", "project");
    let mut request = auto_sync_request(["notes".to_owned()].into_iter().collect());
    request.project_root = Some(repo);
    assert!(!request.force);
    let outcome = run_sync(&fx.env, &request).expect("auto");
    assert!(
        outcome
            .plan
            .items
            .iter()
            .all(|i| i.scope == Scope::Personal)
    );
    assert!(!actions(&outcome, "notes").is_empty());
    assert!(actions(&outcome, "wells").is_empty());
}

#[test]
fn debouncer_merges_changes_and_waits_for_quiet() {
    let mut deb = AutoSyncDebouncer::default();
    let snap = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    };
    deb.observe(snap(&[("a", "1"), ("b", "1")]), 0);
    assert!(!deb.has_pending(), "first observation is the baseline");
    deb.observe(snap(&[("a", "2"), ("b", "1")]), 1_000);
    deb.observe(snap(&[("a", "2"), ("b", "2"), ("c", "1")]), 2_500);
    assert!(deb.take_due(4_000, AUTO_SYNC_DEBOUNCE_MS).is_empty());
    let due = deb.take_due(4_500, AUTO_SYNC_DEBOUNCE_MS);
    assert_eq!(due.into_iter().collect::<Vec<_>>(), vec!["a", "b", "c"]);
    assert!(!deb.has_pending());
    deb.observe(snap(&[("a", "2"), ("b", "2")]), 5_000);
    assert_eq!(
        deb.take_due(7_000, AUTO_SYNC_DEBOUNCE_MS).len(),
        1,
        "deletion is a change"
    );
    deb.reset();
    deb.observe(snap(&[("z", "1")]), 8_000);
    assert!(!deb.has_pending());
}

#[test]
fn notify_dedupe_reports_each_skip_once_per_content() {
    let fx = Fixture::new("apply-dedupe");
    fx.personal("notes", "v1");
    let plan = run_sync(
        &fx.env,
        &SyncRequest {
            filter: only("notes"),
            dry_run: true,
            ..SyncRequest::default()
        },
    )
    .expect("plan")
    .plan;
    let item = &plan.items[0];
    let mut dedupe = NotifyDedupe::default();
    assert!(dedupe.should_notify(item, "tree-1"));
    assert!(!dedupe.should_notify(item, "tree-1"));
    assert!(dedupe.should_notify(item, "tree-2"));
}

#[test]
fn personal_fingerprints_change_with_content() {
    let fx = Fixture::new("apply-fp");
    let dir = fx.personal("notes", "v1");
    let first = personal_fingerprints(&fx.env.personal_dir);
    assert_eq!(first.keys().collect::<Vec<_>>(), vec!["notes"]);
    write(&dir.join("SKILL.md"), "something much longer than before");
    assert_ne!(personal_fingerprints(&fx.env.personal_dir), first);
    assert!(personal_fingerprints(&fx.root().join("missing")).is_empty());
}
