use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::*;

const ROOT: &str = "/h/.claude/skills";

fn entry(rel: &str, sha: &str) -> TreeEntry {
    TreeEntry {
        rel: rel.to_owned(),
        sha256: sha.to_owned(),
        size: 1,
        executable: false,
    }
}

fn source(name: &str, scope: Scope, files: &[(&str, &str)]) -> SkillSource {
    let files: Vec<TreeEntry> = files.iter().map(|(r, s)| entry(r, s)).collect();
    SkillSource {
        name: name.to_owned(),
        scope,
        kind: SkillKind::Skill,
        description: "d".to_owned(),
        origin: PathBuf::from("/src").join(name),
        tree_sha256: tree_sha256(&files),
        files,
        version: "0.4.0".to_owned(),
        invalid: None,
    }
}

fn catalog(skills: Vec<SkillSource>) -> Catalog {
    Catalog {
        skills,
        project_root: None,
        warnings: Vec::new(),
    }
}

fn install(name: &str, index: usize) -> Placement {
    Placement {
        name: name.to_owned(),
        scope: Scope::Personal,
        target: Some(TargetId::Claude),
        root: PathBuf::from(ROOT),
        want: Want::Install(index),
    }
}

fn remove(name: &str) -> Placement {
    Placement {
        want: Want::Remove,
        ..install(name, 0)
    }
}

fn marker(name: &str) -> Marker {
    Marker {
        managed_by: "wells".to_owned(),
        name: name.to_owned(),
        scope: Scope::Personal,
        source: "/src".to_owned(),
        version: "0.3.0".to_owned(),
        tree_sha256: String::new(),
    }
}

fn on_disk(name: &str, files: &[(&str, &str)], managed: bool) -> TargetDirState {
    TargetDirState {
        exists: true,
        marker: managed.then(|| marker(name)),
        files: files
            .iter()
            .map(|(r, s)| ((*r).to_owned(), (*s).to_owned()))
            .collect(),
        problem: None,
    }
}

fn ledger_for(name: &str, files: &[(&str, &str)], tree: &str) -> Ledger {
    Ledger {
        schema: 1,
        entries: vec![LedgerEntry {
            target_root: PathBuf::from(ROOT),
            name: name.to_owned(),
            scope: Scope::Personal,
            version: "0.3.0".to_owned(),
            tree_sha256: tree.to_owned(),
            files: files
                .iter()
                .map(|(r, s)| ((*r).to_owned(), (*s).to_owned()))
                .collect(),
            written_at_ms: 1,
        }],
    }
}

fn plan_one(
    placement: Placement,
    cat: &Catalog,
    state: Option<TargetDirState>,
    ledger: &Ledger,
    force: bool,
) -> PlanItem {
    let dir = placement.root.join(&placement.name);
    let snapshots: BTreeMap<PathBuf, TargetDirState> =
        state.into_iter().map(|s| (dir.clone(), s)).collect();
    let plan = plan_sync(&[placement], cat, &snapshots, ledger, force);
    plan.items.into_iter().next().expect("one item")
}

#[test]
fn missing_folder_is_created() {
    let cat = catalog(vec![source("a", Scope::Personal, &[("SKILL.md", "1")])]);
    let item = plan_one(install("a", 0), &cat, None, &Ledger::default(), false);
    assert_eq!(item.action, Action::Create);
    assert_eq!(item.dir, Path::new(ROOT).join("a"));
    assert!(item.writes() && !item.needs_attention());
}

#[test]
fn intact_and_equal_is_unchanged() {
    let files = [("SKILL.md", "1"), ("ref.md", "2")];
    let src = source("a", Scope::Personal, &files);
    let ledger = ledger_for("a", &files, &src.tree_sha256);
    let cat = catalog(vec![src]);
    let state = on_disk(
        "a",
        &[("SKILL.md", "1"), ("ref.md", "2"), ("mine.md", "9")],
        true,
    );
    let item = plan_one(install("a", 0), &cat, Some(state), &ledger, false);
    assert_eq!(item.action, Action::Unchanged);
}

#[test]
fn source_change_updates_and_deletes_only_stale_ledger_files() {
    let old = [("SKILL.md", "1"), ("old.md", "2")];
    let cat = catalog(vec![source(
        "a",
        Scope::Personal,
        &[("SKILL.md", "1b"), ("new.md", "3")],
    )]);
    let ledger = ledger_for("a", &old, "t");
    let state = on_disk(
        "a",
        &[("SKILL.md", "1"), ("old.md", "2"), ("user.md", "u")],
        true,
    );
    let item = plan_one(install("a", 0), &cat, Some(state), &ledger, false);
    assert_eq!(item.action, Action::Update);
    assert_eq!(item.delete, vec!["old.md".to_owned()]);
    assert_eq!(item.from_version.as_deref(), Some("0.3.0"));
    assert_eq!(item.to_version.as_deref(), Some("0.4.0"));
}

#[test]
fn edited_copy_is_modified_and_force_marks_replace() {
    let files = [("SKILL.md", "1")];
    let cat = catalog(vec![source("a", Scope::Personal, &[("SKILL.md", "2")])]);
    let ledger = ledger_for("a", &files, "t");
    let edited = on_disk("a", &[("SKILL.md", "user-edit")], true);
    let item = plan_one(install("a", 0), &cat, Some(edited.clone()), &ledger, false);
    assert_eq!((item.action, item.label()), (Action::Modified, "skip"));
    assert!(item.needs_attention() && !item.writes());
    let forced = plan_one(install("a", 0), &cat, Some(edited), &ledger, true);
    assert_eq!(
        (forced.action, forced.label()),
        (Action::Modified, "replace")
    );
    assert!(forced.force && forced.writes() && !forced.needs_attention());
    let deleted = on_disk("a", &[], true);
    let gone = plan_one(install("a", 0), &cat, Some(deleted), &ledger, false);
    assert_eq!(
        gone.action,
        Action::Modified,
        "deleting a managed file counts as an edit"
    );
}

#[test]
fn missing_ledger_entry_is_treated_as_modified() {
    let cat = catalog(vec![source("a", Scope::Personal, &[("SKILL.md", "1")])]);
    let state = on_disk("a", &[("SKILL.md", "1")], true);
    let item = plan_one(
        install("a", 0),
        &cat,
        Some(state),
        &Ledger::default(),
        false,
    );
    assert_eq!(item.action, Action::Modified);
}

#[test]
fn unmarked_folder_is_unmanaged_even_with_force() {
    let cat = catalog(vec![source(
        "review",
        Scope::Personal,
        &[("SKILL.md", "1")],
    )]);
    let state = on_disk("review", &[("SKILL.md", "hand")], false);
    for force in [false, true] {
        let item = plan_one(
            install("review", 0),
            &cat,
            Some(state.clone()),
            &Ledger::default(),
            force,
        );
        assert_eq!((item.action, item.label()), (Action::Unmanaged, "conflict"));
        assert!(!item.writes() && item.needs_attention());
    }
    let mut foreign = on_disk("review", &[("SKILL.md", "1")], true);
    foreign.marker = Some(marker("other-name"));
    let item = plan_one(
        install("review", 0),
        &cat,
        Some(foreign),
        &Ledger::default(),
        true,
    );
    assert_eq!(item.action, Action::Unmanaged);
    let mut weird = on_disk("review", &[], true);
    weird.problem = Some("symlink".to_owned());
    let item = plan_one(
        install("review", 0),
        &cat,
        Some(weird),
        &Ledger::default(),
        true,
    );
    assert_eq!(item.action, Action::Unmanaged);
}

#[test]
fn legacy_wells_is_taken_over_only_on_hash_match_and_single_file() {
    let cat = catalog(vec![source(
        "wells",
        Scope::Builtin,
        &[("SKILL.md", "new")],
    )]);
    let placement = || Placement {
        scope: Scope::Builtin,
        ..install("wells", 0)
    };
    let legacy = LEGACY_WELLS_SKILL_SHA256[0];
    let hit = on_disk("wells", &[("SKILL.md", legacy)], false);
    let item = plan_one(placement(), &cat, Some(hit), &Ledger::default(), false);
    assert_eq!(item.action, Action::Update);
    assert!(item.legacy);
    assert_eq!(status_for(Some(&item), true), TargetStatus::Outdated);
    let miss = on_disk("wells", &[("SKILL.md", "hand-edited")], false);
    let item = plan_one(placement(), &cat, Some(miss), &Ledger::default(), true);
    assert_eq!(item.action, Action::Unmanaged);
    let extra = on_disk("wells", &[("SKILL.md", legacy), ("notes.md", "x")], false);
    let item = plan_one(placement(), &cat, Some(extra), &Ledger::default(), false);
    assert_eq!(item.action, Action::Unmanaged);
    let other = on_disk("review", &[("SKILL.md", legacy)], false);
    let cat2 = catalog(vec![source(
        "review",
        Scope::Personal,
        &[("SKILL.md", "x")],
    )]);
    let item = plan_one(
        install("review", 0),
        &cat2,
        Some(other),
        &Ledger::default(),
        false,
    );
    assert_eq!(item.action, Action::Unmanaged);
}

#[test]
fn removal_deletes_intact_copies_and_keeps_edited_ones() {
    let files = [("SKILL.md", "1"), ("r/x.md", "2")];
    let ledger = ledger_for("a", &files, "t");
    let cat = catalog(Vec::new());
    let intact = on_disk("a", &files, true);
    let item = plan_one(remove("a"), &cat, Some(intact), &ledger, false);
    assert_eq!(item.action, Action::Remove);
    assert_eq!(
        item.delete,
        vec!["SKILL.md".to_owned(), "r/x.md".to_owned()]
    );
    let edited = on_disk("a", &[("SKILL.md", "edit"), ("r/x.md", "2")], true);
    for force in [false, true] {
        let item = plan_one(remove("a"), &cat, Some(edited.clone()), &ledger, force);
        assert_eq!(item.action, Action::Keep);
        assert!(item.needs_attention());
    }
    let unmarked = on_disk("a", &files, false);
    assert_eq!(
        plan_one(remove("a"), &cat, Some(unmarked), &ledger, false).action,
        Action::Keep
    );
    let gone = plan_one(remove("a"), &cat, None, &ledger, false);
    assert_eq!(gone.action, Action::Remove);
}

#[test]
fn blocked_placements_carry_the_trust_command() {
    let placement = Placement {
        name: "deploy".to_owned(),
        scope: Scope::Project,
        target: None,
        root: PathBuf::from("/repo"),
        want: Want::Blocked("not trusted: wells skill trust deploy --sha 12345678".to_owned()),
    };
    let item = plan_one(
        placement,
        &catalog(Vec::new()),
        None,
        &Ledger::default(),
        true,
    );
    assert_eq!(item.action, Action::Blocked);
    assert_eq!(item.dir, Path::new("/repo"));
    assert!(item.reason.as_deref().unwrap_or_default().contains("--sha"));
    assert!(item.needs_attention() && !item.writes());
}

#[test]
fn plan_summary_counts_cli_labels_in_order() {
    let mk = |action, force| PlanItem {
        action,
        force,
        ..plan_one(
            install("a", 0),
            &catalog(vec![source("a", Scope::Personal, &[])]),
            None,
            &Ledger::default(),
            false,
        )
    };
    let plan = SyncPlan {
        items: vec![
            mk(Action::Update, false),
            mk(Action::Modified, false),
            mk(Action::Unmanaged, false),
            mk(Action::Blocked, false),
            mk(Action::Remove, false),
            mk(Action::Modified, true),
        ],
        force: false,
    };
    assert_eq!(
        plan.summary(),
        "1 update, 1 replace, 1 remove, 1 skip, 1 conflict, 1 blocked"
    );
    assert!(plan.needs_attention());
    assert_eq!(SyncPlan::default().summary(), "nothing to sync");
    assert!(!SyncPlan::default().needs_attention());
}

#[test]
fn status_maps_plan_actions_to_list_labels() {
    let cat = catalog(vec![source("a", Scope::Personal, &[("SKILL.md", "1")])]);
    let base = plan_one(install("a", 0), &cat, None, &Ledger::default(), false);
    let with = |action| PlanItem {
        action,
        ..base.clone()
    };
    let cases = [
        (Action::Create, "missing"),
        (Action::Unchanged, "synced"),
        (Action::Update, "out of sync"),
        (Action::Modified, "edited"),
        (Action::Keep, "edited"),
        (Action::Unmanaged, "conflict"),
        (Action::Blocked, "-"),
        (Action::Remove, "-"),
    ];
    for (action, label) in cases {
        assert_eq!(
            status_for(Some(&with(action)), true).label(),
            label,
            "{action:?}"
        );
    }
    let builtin = PlanItem {
        scope: Scope::Builtin,
        ..with(Action::Update)
    };
    assert_eq!(status_for(Some(&builtin), true), TargetStatus::Outdated);
    assert_eq!(status_for(Some(&base), false).label(), "off");
    assert_eq!(status_for(None, true).label(), "-");
    assert_eq!(TargetStatus::Synced.legacy_status(), "up_to_date");
    assert_eq!(TargetStatus::Edited.legacy_status(), "modified");
    assert_eq!(TargetStatus::Conflict.legacy_status(), "unmanaged");
}
