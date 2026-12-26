use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::builtin::{HERMES_EXTRA_FILES, HERMES_REFERENCE, WELLS_FILES};
use super::test_support::{Fixture, write};
use super::*;
use crate::osc_recovery::sha256_hex;

const SKILL_0_2_0: &str = include_str!("../../tests/fixtures/wells-skill-0.2.0.md");

const RELEASED_SINGLE_FILE_HASHES: &[(&str, &str)] = &[
    (
        "0.1.0-preview.1",
        "ba71e79aa60b627c08e0e8cdc9dcfdfdfabd35f5b53474743268e7e48250f95e",
    ),
    (
        "0.2.0",
        "bd65a393b224c25cd56c7ae951d4a58d79e4330eb0c82f5c2de5ca0f4154ee64",
    ),
    (
        "0.3.0-0.3.2",
        "7f5da5e511a707d65dd89461cc4ad09ae4dd9cac23a6692bc6249c3d3b34aa78",
    ),
    (
        "last single-file (F69 + F74)",
        "ec1e6ba684f411f888173e53e1d1675fa2ab30bc5e0e695eeb54d630465e1f66",
    ),
];

fn references() -> Vec<&'static str> {
    WELLS_SKILL_FILES
        .iter()
        .map(|(rel, _)| *rel)
        .filter(|rel| rel.starts_with("references/"))
        .collect()
}

fn linked_paths(markdown: &str) -> BTreeSet<String> {
    markdown
        .split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .filter(|target| target.ends_with(".md") && !target.contains("://"))
        .map(str::to_owned)
        .collect()
}

fn files_on_disk(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).expect("read skill dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{prefix}{name}");
        if entry.path().is_dir() {
            files_on_disk(&entry.path(), &format!("{rel}/"), out);
        } else {
            out.insert(rel);
        }
    }
}

#[test]
fn main_skill_is_short_and_puts_rules_and_worker_section_first() {
    assert!(EMBEDDED_SKILL_MD.lines().count() <= 150);
    let fm = parse_frontmatter(EMBEDDED_SKILL_MD, "wells").expect("frontmatter");
    assert!(fm.description.contains("WELLS_SESSION_ID"));
    let rules = EMBEDDED_SKILL_MD.find("## Operating rules").expect("rules");
    let worker = EMBEDDED_SKILL_MD
        .find("## If you are a worker")
        .expect("worker section");
    let quick = EMBEDDED_SKILL_MD.find("## Quick reference").expect("table");
    assert!(rules < worker && worker < quick);
    for needle in [
        "wells send \"$WELLS_PARENT_SESSION_ID\"",
        "--state blocked,done,error,exited",
        "wells supervise --parent",
        "wells workflow run",
        "wells report --state needs_you",
    ] {
        assert!(EMBEDDED_SKILL_MD.contains(needle), "missing {needle}");
    }
}

#[test]
fn every_reference_is_linked_exists_and_has_no_frontmatter() {
    let refs = references();
    assert!((4..=6).contains(&refs.len()), "{refs:?}");
    let linked = linked_paths(EMBEDDED_SKILL_MD);
    let wanted: BTreeSet<String> = refs.iter().map(|r| (*r).to_owned()).collect();
    assert_eq!(linked, wanted);
    for (rel, text) in WELLS_SKILL_FILES.iter().filter(|(r, _)| *r != "SKILL.md") {
        assert!(!text.starts_with("---"), "{rel} has frontmatter");
        for link in linked_paths(text) {
            assert!(
                wells_skill_text(&format!("references/{link}")).is_some(),
                "{rel} links to missing {link}"
            );
        }
    }
}

#[test]
fn embedded_files_match_the_asset_folder_with_no_orphans() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/skills/wells");
    let mut on_disk = BTreeSet::new();
    files_on_disk(&dir, "", &mut on_disk);
    let text: BTreeSet<String> = WELLS_SKILL_FILES
        .iter()
        .map(|(r, _)| (*r).to_owned())
        .collect();
    let bytes: BTreeSet<String> = WELLS_FILES.iter().map(|(r, _)| (*r).to_owned()).collect();
    let with_hermes: BTreeSet<String> = text
        .iter()
        .cloned()
        .chain(HERMES_EXTRA_FILES.iter().map(|(rel, _)| (*rel).to_owned()))
        .collect();
    assert_eq!(on_disk, with_hermes);
    assert!(!text.contains(HERMES_REFERENCE));
    assert_eq!(text, bytes);
    for (rel, data) in WELLS_FILES {
        assert_eq!(wells_skill_text(rel).map(str::as_bytes), Some(*data));
    }
}

#[test]
fn legacy_list_holds_every_released_single_file_skill() {
    for (version, hash) in RELEASED_SINGLE_FILE_HASHES {
        assert!(
            LEGACY_WELLS_SKILL_SHA256.contains(hash),
            "legacy list misses {version}"
        );
    }
    assert_eq!(
        sha256_hex(SKILL_0_2_0.as_bytes()),
        RELEASED_SINGLE_FILE_HASHES[1].1
    );
    assert!(LEGACY_WELLS_SKILL_SHA256.iter().all(|h| h.len() == 64));
    let unique: BTreeSet<&&str> = LEGACY_WELLS_SKILL_SHA256.iter().collect();
    assert_eq!(unique.len(), LEGACY_WELLS_SKILL_SHA256.len());
    let current = sha256_hex(EMBEDDED_SKILL_MD.as_bytes());
    assert!(!LEGACY_WELLS_SKILL_SHA256.contains(&current.as_str()));
    assert!(WELLS_FILES.len() > 1);
}

#[test]
fn legacy_single_file_install_upgrades_to_the_full_folder() {
    let fx = Fixture::new("wells-legacy");
    let dir = fx.env.global_root(TargetId::Claude).join("wells");
    write(&dir.join("SKILL.md"), SKILL_0_2_0);
    let loaded = load_state(&fx.env, None).expect("load");
    let states = wells_target_states(&fx.env, &loaded);
    let claude = states.iter().find(|s| s.target == TargetId::Claude);
    assert_eq!(claude.map(|s| s.status), Some(TargetStatus::Outdated));
    assert_eq!(outdated_targets(&states), vec![TargetId::Claude]);
    let request = SyncRequest {
        project_root: None,
        filter: PlacementFilter {
            only: [WELLS_SKILL_NAME.to_owned()].into_iter().collect(),
            ..PlacementFilter::default()
        },
        force: false,
        dry_run: false,
    };
    run_sync(&fx.env, &request).expect("sync");
    for (rel, text) in WELLS_SKILL_FILES {
        assert_eq!(fs::read_to_string(dir.join(rel)).expect("file"), *text);
    }
    let loaded = load_state(&fx.env, None).expect("reload");
    let states = wells_target_states(&fx.env, &loaded);
    assert!(states.iter().all(|s| s.status == TargetStatus::Synced));
    assert_eq!(outdated_hint(&states), None);
}

fn state(target: TargetId, status: TargetStatus, version: Option<&str>) -> WellsTargetState {
    WellsTargetState {
        target,
        status,
        installed_version: version.map(str::to_owned),
    }
}

#[test]
fn skill_notice_shows_only_for_outdated_copies_not_dismissed_for_this_version() {
    use TargetStatus::{Edited, Missing, Outdated, Synced};
    let outdated = [
        state(TargetId::Agents, Outdated, Some("0.2.0")),
        state(TargetId::Claude, Outdated, Some("legacy")),
        state(TargetId::Codex, Synced, Some("0.3.3")),
        state(TargetId::Agy, Missing, None),
    ];
    let notice = skill_notice(&outdated, None, "0.3.3").expect("banner");
    assert_eq!(notice.outdated, vec![TargetId::Agents, TargetId::Claude]);
    assert_eq!(
        notice.text(),
        "Wells skill is out of date for Shared, Claude Code (installed 0.2.0, current 0.3.3)."
    );
    assert_eq!(skill_notice(&outdated, Some("0.3.3"), "0.3.3"), None);
    assert!(skill_notice(&outdated, Some("0.3.2"), "0.3.3").is_some());
    let modified = [
        state(TargetId::Claude, Edited, Some("0.2.0")),
        state(TargetId::Codex, Synced, None),
    ];
    assert_eq!(skill_notice(&modified, None, "0.3.3"), None);
    let missing = TargetId::ALL.map(|t| state(t, Missing, None));
    assert_eq!(skill_notice(&missing, None, "0.3.3"), None);
    let mixed = [
        state(TargetId::Claude, Edited, Some("0.2.0")),
        state(TargetId::Codex, Outdated, Some("legacy")),
    ];
    let notice = skill_notice(&mixed, None, "0.3.3").expect("mixed banner");
    assert_eq!(notice.outdated, vec![TargetId::Codex]);
    assert!(
        notice
            .text()
            .contains("installed by an older Wells, current 0.3.3")
    );
    assert_eq!(
        outdated_hint(&mixed).as_deref(),
        Some("Wells skill is out of date in 1 agent folder: run wells skill sync --only wells")
    );
}

fn builtin_skill_md(name: &str) -> &'static str {
    let skill = super::builtin::BUILTIN_SKILLS
        .iter()
        .find(|s| s.name == name)
        .expect("builtin skill");
    let (_, bytes) = skill
        .files
        .iter()
        .find(|(rel, _)| *rel == "SKILL.md")
        .expect("SKILL.md");
    std::str::from_utf8(bytes).expect("utf8")
}

#[test]
fn multi_agent_workflows_close_workers_before_removing_worktrees() {
    for (name, worker) in [
        ("wells-parallel", "w1"),
        ("wells-write-review", "reviewer"),
        ("wells-bug-hunt", "h1"),
    ] {
        let text = builtin_skill_md(name);
        let close = text
            .find(&format!("wells rm --force {worker}"))
            .unwrap_or_else(|| panic!("{name} never closes {worker}"));
        if let Some(remove) = text.find("git worktree remove") {
            assert!(close < remove, "{name} removes worktrees before closing");
        }
    }
    assert!(builtin_skill_md("wells-issue-to-pr").contains("wells rm --force"));
}

#[test]
fn cleanup_guidance_prefers_rm_force_for_finished_children() {
    assert!(EMBEDDED_SKILL_MD.contains("wells rm --force <worker>"));
    let cleanup = wells_skill_text("references/recovery-and-cleanup.md").expect("cleanup");
    assert!(cleanup.contains("close it\nwith `wells rm --force <target>`"));
    assert!(cleanup.contains("stays listed as Exited"));
}
