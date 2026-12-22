use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::test_support::{Fixture, chmod, skill_md, write, write_skill};
use super::trust::check_sha_prefix;
use super::*;
use crate::osc_recovery::sha256_hex;

#[test]
fn names_follow_the_agent_skills_pattern() {
    for ok in ["a", "pr-checklist", "0day", "x-1-2", &"a".repeat(64)] {
        assert!(validate_name(ok).is_ok(), "{ok}");
    }
    for bad in [
        "",
        "-lead",
        "Upper",
        "has space",
        "dot.name",
        "a_b",
        &"a".repeat(65),
        "é",
    ] {
        assert!(validate_name(bad).is_err(), "{bad}");
    }
}

#[test]
fn wells_and_wells_prefix_are_reserved_for_custom_skills() {
    assert!(is_reserved_name("wells"));
    assert!(is_reserved_name("wells-parallel"));
    assert!(!is_reserved_name("wellsish"));
    assert!(!is_reserved_name("my-wells"));
    let err = validate_custom_name("wells-review").unwrap_err();
    assert!(
        err.contains("reserved") && err.contains("my-review"),
        "{err}"
    );
    assert!(validate_custom_name("wells").is_err());
    assert!(validate_custom_name("review").is_ok());
}

#[test]
fn frontmatter_requires_matching_name_and_description() {
    let ok = parse_frontmatter(&skill_md("demo", "Does demo things."), "demo").expect("ok");
    assert_eq!(ok.description, "Does demo things.");
    let quoted = "---\nname: \"demo\"\ndescription: 'Quoted'\n---\n";
    assert_eq!(
        parse_frontmatter(quoted, "demo")
            .expect("quoted")
            .description,
        "Quoted"
    );
    let folded = "---\nname: demo\ndescription: >\n  first line\n  second line\nother: x\n---\n";
    assert_eq!(
        parse_frontmatter(folded, "demo")
            .expect("folded")
            .description,
        "first line second line"
    );
    let cases = [
        ("no frontmatter", "demo"),
        ("---\nname: other\ndescription: d\n---\n", "demo"),
        ("---\nname: demo\n---\n", "demo"),
        ("---\nname: demo\ndescription:\n---\n", "demo"),
        ("---\ndescription: d\n---\n", "demo"),
        ("---\nname: demo\ndescription: d\n", "demo"),
    ];
    for (text, folder) in cases {
        assert!(parse_frontmatter(text, folder).is_err(), "{text:?}");
    }
    let long = format!("---\nname: demo\ndescription: {}\n---\n", "x".repeat(1025));
    assert!(
        parse_frontmatter(&long, "demo")
            .unwrap_err()
            .contains("1024")
    );
    let max = format!("---\nname: demo\ndescription: {}\n---\n", "x".repeat(1024));
    assert!(parse_frontmatter(&max, "demo").is_ok());
}

#[test]
fn builtin_wells_frontmatter_parses_and_current_hash_is_legacy_listed() {
    let fm = parse_frontmatter(EMBEDDED_SKILL_MD, "wells").expect("builtin frontmatter");
    assert!(!fm.description.is_empty());
    assert!(LEGACY_WELLS_SKILL_SHA256.contains(&sha256_hex(EMBEDDED_SKILL_MD.as_bytes()).as_str()));
    assert!(LEGACY_WELLS_SKILL_SHA256.iter().all(|h| h.len() == 64));
}

#[test]
fn tree_limits_reject_large_deep_many_and_symlinked_content() {
    let fx = Fixture::new("limits");
    let dir = fx.personal("big", "d");
    write(
        &dir.join("blob.bin"),
        &"x".repeat(MAX_FILE_BYTES as usize + 1),
    );
    assert!(walk_tree(&dir).unwrap_err().contains("1 MiB"));

    let deep = fx.personal("deep", "d");
    write(&deep.join("a/b/c/d/ok.md"), "ok");
    assert!(walk_tree(&deep).is_ok());
    write(&deep.join("a/b/c/d/e/too-deep.md"), "no");
    assert!(walk_tree(&deep).unwrap_err().contains("nested"));

    let many = fx.personal("many", "d");
    for i in 0..MAX_FILES {
        write(&many.join(format!("refs/{i}.md")), "x");
    }
    assert!(walk_tree(&many).unwrap_err().contains("200"));

    let total = fx.personal("total", "d");
    for i in 0..6 {
        write(
            &total.join(format!("{i}.bin")),
            &"y".repeat(1024 * 1024 - 10),
        );
    }
    assert!(walk_tree(&total).unwrap_err().contains("5 MiB"));

    let linked = fx.personal("linked", "d");
    symlink("/etc/hosts", linked.join("hosts")).expect("symlink");
    assert!(walk_tree(&linked).unwrap_err().contains("symlink"));
}

#[test]
fn tree_sha_is_stable_across_creation_order_and_tracks_exec_bit_only() {
    let fx = Fixture::new("treesha");
    let a = fx.root().join("a");
    let b = fx.root().join("b");
    write(&a.join("one.md"), "1");
    write(&a.join("sub/two.sh"), "2");
    write(&b.join("sub/two.sh"), "2");
    write(&b.join("one.md"), "1");
    let hash = |dir: &Path| tree_sha256(&walk_tree(dir).expect("walk"));
    assert_eq!(hash(&a), hash(&b));
    chmod(&a.join("one.md"), 0o600);
    assert_eq!(hash(&a), hash(&b), "non-exec permission bits are ignored");
    chmod(&a.join("sub/two.sh"), 0o755);
    assert_ne!(hash(&a), hash(&b), "exec bit is part of the tree");
    write(&b.join("one.md"), "1!");
    assert_ne!(tree_sha256(&walk_tree(&b).expect("walk")), hash(&a));
}

#[test]
fn safe_relative_rejects_escapes() {
    for bad in ["../x", "/etc/passwd", "a/../../x", "", "./a"] {
        assert!(safe_relative(bad).is_err(), "{bad}");
    }
    for ok in ["SKILL.md", "references/a.md", "a/b/c.sh"] {
        assert!(safe_relative(ok).is_ok(), "{ok}");
    }
}

#[test]
fn catalog_scans_three_layers_with_project_over_personal() {
    let fx = Fixture::new("catalog");
    fx.personal("review", "personal review");
    fx.personal("notes", "notes");
    write_skill(
        &fx.env.personal_dir.join("wells-mine"),
        "wells-mine",
        "reserved",
    );
    write(&fx.env.personal_dir.join("loose.md"), "not a folder");
    fs::create_dir_all(fx.env.personal_dir.join(".hidden")).expect("hidden");
    let repo = fx.root().join("repo");
    write_skill(
        &repo.join(".wells/skills/review"),
        "review",
        "project review",
    );
    write_skill(
        &repo.join(".wells/skills/wells-parallel"),
        "wells-parallel",
        "x",
    );
    write(&repo.join(".wells/skills/flow/workflow.json"), "{}");
    write(
        &repo.join(".wells/skills/flow/SKILL.md"),
        &skill_md("flow", "a flow"),
    );

    let catalog = scan_catalog(&fx.env, Some(&repo));
    let names: Vec<(&str, Scope)> = catalog
        .skills
        .iter()
        .map(|s| (s.name.as_str(), s.scope))
        .collect();
    assert_eq!(names[0], ("wells", Scope::Builtin));
    assert!(names.contains(&("notes", Scope::Personal)));
    assert!(
        !names
            .iter()
            .any(|(n, _)| *n == "loose.md" || *n == ".hidden")
    );
    let found = catalog.find("review", None).expect("review");
    assert_eq!(found.scope, Scope::Project);
    assert_eq!(found.description, "project review");
    assert!(catalog.shadows_personal(found));
    assert_eq!(
        catalog
            .find("review", Some(Scope::Personal))
            .expect("p")
            .scope,
        Scope::Personal
    );
    for reserved in ["wells-mine", "wells-parallel"] {
        let s = catalog
            .skills
            .iter()
            .find(|s| s.name == reserved && s.scope != Scope::Builtin)
            .expect(reserved);
        assert!(
            s.invalid
                .as_deref()
                .unwrap_or_default()
                .contains("reserved")
        );
    }
    let flow = catalog.find("flow", None).expect("flow");
    assert_eq!(flow.kind, SkillKind::Workflow);
    assert!(flow.is_valid());
}

#[test]
fn catalog_marks_symlinked_folders_and_missing_skill_md_invalid() {
    let fx = Fixture::new("invalid");
    let real = fx.root().join("elsewhere/linked");
    write_skill(&real, "linked", "d");
    fs::create_dir_all(&fx.env.personal_dir).expect("dir");
    symlink(&real, fx.env.personal_dir.join("linked")).expect("symlink");
    fs::create_dir_all(fx.env.personal_dir.join("empty")).expect("empty");
    let catalog = scan_catalog(&fx.env, None);
    let linked = catalog.find("linked", None).expect("linked");
    assert!(
        linked
            .invalid
            .as_deref()
            .unwrap_or_default()
            .contains("symlink")
    );
    let empty = catalog.find("empty", None).expect("empty");
    assert!(
        empty
            .invalid
            .as_deref()
            .unwrap_or_default()
            .contains("SKILL.md")
    );
}

#[test]
fn trust_is_bound_to_tree_hash_and_prefix() {
    let repo = Path::new("/repo");
    let store = TrustStore::default().trusted(TrustRecord {
        repo_root: repo.to_path_buf(),
        name: "deploy".to_owned(),
        tree_sha256: "abcdef0123456789".to_owned(),
        trusted_at_ms: 1,
    });
    assert_eq!(
        store.state(repo, "deploy", "abcdef0123456789"),
        TrustState::Trusted
    );
    assert_eq!(store.state(repo, "deploy", "ffff"), TrustState::Changed);
    assert_eq!(
        store.state(Path::new("/other"), "deploy", "x"),
        TrustState::Untrusted
    );
    assert_eq!(
        store.untrusted(repo, "deploy").state(repo, "deploy", "x"),
        TrustState::Untrusted
    );
    assert!(check_sha_prefix("abcdef01", "abcdef0123456789").is_ok());
    assert!(check_sha_prefix("ABCDEF01", "abcdef0123456789").is_ok());
    assert!(check_sha_prefix("abcdef0", "abcdef0123456789").is_err());
    assert!(check_sha_prefix("abcdef02", "abcdef0123456789").is_err());
    assert!(check_sha_prefix("zzzzzzzz", "zzzzzzzz").is_err());
}

#[test]
fn trust_store_round_trips_and_rejects_corruption() {
    let fx = Fixture::new("trustfile");
    let path = fx.env.trust_path();
    assert_eq!(
        TrustStore::load(&path).expect("missing"),
        TrustStore::default()
    );
    let store = TrustStore::default().trusted(TrustRecord {
        repo_root: "/r".into(),
        name: "a".to_owned(),
        tree_sha256: "h".to_owned(),
        trusted_at_ms: 5,
    });
    store.save(&path).expect("save");
    assert_eq!(TrustStore::load(&path).expect("load"), store);
    fs::write(&path, "{").expect("corrupt");
    assert!(TrustStore::load(&path).is_err());
}

#[test]
fn config_defaults_when_missing_or_corrupt_and_round_trips() {
    let fx = Fixture::new("config");
    let (missing, warning) = load_config(&fx.env.config_path);
    assert_eq!(missing, SkillsConfig::default());
    assert!(warning.is_none());
    assert!(!missing.auto_sync_personal);
    assert_eq!(missing.targets.len(), 4);
    write(&fx.env.config_path, "{not json");
    let (corrupt, warning) = load_config(&fx.env.config_path);
    assert_eq!(corrupt, SkillsConfig::default());
    assert!(warning.expect("warning").contains("not valid"));
    write(&fx.env.config_path, r#"{"schema":1,"disabled":["old"]}"#);
    let (partial, _) = load_config(&fx.env.config_path);
    assert!(!partial.is_enabled("old"));
    assert_eq!(partial.targets.len(), 4);
    assert!(!partial.auto_sync_personal);
    let changed = partial
        .with_auto_sync(true)
        .with_target(TargetId::Agy, false)
        .with_enabled("old", true);
    save_config(&fx.env.config_path, &changed).expect("save");
    let (loaded, _) = load_config(&fx.env.config_path);
    assert_eq!(loaded, changed);
    assert!(!loaded.target_enabled(TargetId::Agy));
    assert!(loaded.is_enabled("old"));
}

#[test]
fn git_exclude_lines_are_appended_once() {
    let lines = vec![
        "/.claude/skills/a/".to_owned(),
        "/.agents/skills/a/".to_owned(),
    ];
    let first = append_exclude_lines("# git\n/.worktrees/", &lines).expect("append");
    assert_eq!(
        first,
        "# git\n/.worktrees/\n/.claude/skills/a/\n/.agents/skills/a/\n"
    );
    assert!(append_exclude_lines(&first, &lines).is_none());
    let dup = vec!["/x/".to_owned(), "/x/".to_owned()];
    assert_eq!(append_exclude_lines("", &dup).expect("dedupe"), "/x/\n");
}

#[test]
fn env_resolves_overrides_and_defaults() {
    let state = Path::new("/state");
    let env = SkillsEnv::from_lookup(state, |key| match key {
        "HOME" => Some("/h".to_owned()),
        _ => None,
    })
    .expect("env");
    assert_eq!(env.personal_dir, Path::new("/h/.config/wells/skills"));
    assert_eq!(env.config_path, Path::new("/h/.config/wells/skills.json"));
    assert_eq!(env.ledger_path(), Path::new("/state/skills/ledger.json"));
    assert_eq!(
        env.global_root(TargetId::Agy),
        Path::new("/h/.gemini/antigravity/skills")
    );
    let custom = SkillsEnv::from_lookup(state, |key| match key {
        "HOME" => Some("/h".to_owned()),
        "WELLS_CONFIG_DIR" => Some("/c".to_owned()),
        "WELLS_SKILLS_DIR" => Some("/s".to_owned()),
        _ => None,
    })
    .expect("custom");
    assert_eq!(custom.personal_dir, Path::new("/s"));
    assert_eq!(custom.config_path, Path::new("/c/skills.json"));
    assert!(SkillsEnv::from_lookup(state, |_| None).is_err());
}
