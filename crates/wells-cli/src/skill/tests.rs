use std::fs;
use std::path::{Path, PathBuf};

use clap::Parser;

use super::hermes_cmd::{HermesArgs, check_only, next_steps};
use super::legacy::{DirState, dir_status, install_into_dir, print_payload};
use super::{OnOff, ScopeArg, SkillCommand, SkillTarget};

#[derive(Parser)]
struct Harness {
    #[command(subcommand)]
    action: SkillCommand,
}

fn parse(args: &[&str]) -> SkillCommand {
    let mut full = vec!["skill"];
    full.extend_from_slice(args);
    Harness::try_parse_from(full).expect("parse").action
}

fn fails(args: &[&str]) -> bool {
    let mut full = vec!["skill"];
    full.extend_from_slice(args);
    Harness::try_parse_from(full).is_err()
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wells-skill-cli-{label}-{}-{}",
        std::process::id(),
        wells_core::skills::now_ms()
    ));
    fs::create_dir_all(&dir).expect("temp");
    dir
}

#[test]
fn parses_catalog_commands() {
    assert!(matches!(
        parse(&["ls", "--scope", "project", "--workflows", "--json"]),
        SkillCommand::Ls {
            scope: Some(ScopeArg::Project),
            workflows: true,
            json: true,
            ..
        }
    ));
    assert!(
        matches!(parse(&["show", "deploy"]), SkillCommand::Show { name, json: false, .. } if name == "deploy")
    );
    assert!(matches!(
        parse(&["add", "./x", "--project", "--name", "y", "--no-sync"]),
        SkillCommand::Add { project: true, no_sync: true, name: Some(n), .. } if n == "y"
    ));
    assert!(matches!(
        parse(&["remove", "x", "--yes"]),
        SkillCommand::Remove {
            yes: true,
            project: false,
            ..
        }
    ));
    assert!(matches!(
        parse(&["enable", "x"]),
        SkillCommand::Enable { .. }
    ));
    assert!(matches!(
        parse(&["disable", "x"]),
        SkillCommand::Disable { .. }
    ));
    assert!(fails(&["trust", "x"]), "--sha is required");
    assert!(
        matches!(parse(&["trust", "x", "--sha", "3f9a1c2e"]), SkillCommand::Trust { sha, .. } if sha == "3f9a1c2e")
    );
    assert!(matches!(
        parse(&["untrust", "x"]),
        SkillCommand::Untrust { sha: None, .. }
    ));
}

#[test]
fn parses_sync_flags_and_auto_toggle() {
    let SkillCommand::Sync {
        target,
        only,
        dry_run,
        force,
        auto,
        json,
        ..
    } = parse(&[
        "sync",
        "--target",
        "claude",
        "--only",
        "a",
        "--only",
        "b",
        "--dry-run",
        "--force",
        "--json",
    ])
    else {
        panic!("sync");
    };
    assert_eq!(target, SkillTarget::Claude);
    assert_eq!(only, vec!["a".to_owned(), "b".to_owned()]);
    assert!(dry_run && force && json && auto.is_none());
    assert!(matches!(
        parse(&["sync", "--auto", "on"]),
        SkillCommand::Sync {
            auto: Some(OnOff::On),
            ..
        }
    ));
    assert!(matches!(
        parse(&["sync", "--auto", "off"]),
        SkillCommand::Sync {
            auto: Some(OnOff::Off),
            ..
        }
    ));
    assert!(fails(&["sync", "--auto", "maybe"]));
    assert!(fails(&["sync", "--target", "gemini"]));
}

#[test]
fn install_and_status_keep_their_flags() {
    assert!(matches!(
        parse(&["install"]),
        SkillCommand::Install {
            target: SkillTarget::All,
            dir: None,
            dry_run: false,
            json: false
        }
    ));
    assert!(matches!(
        parse(&["install", "--target", "agy", "--dir", "/tmp/s", "--dry-run", "--json"]),
        SkillCommand::Install { target: SkillTarget::Agy, dir: Some(d), dry_run: true, json: true } if d == Path::new("/tmp/s")
    ));
    assert!(matches!(
        parse(&["status", "--target", "codex", "--json"]),
        SkillCommand::Status {
            target: SkillTarget::Codex,
            dir: None,
            json: true,
            ..
        }
    ));
    assert!(matches!(
        parse(&["print"]),
        SkillCommand::Print {
            file: None,
            all: false
        }
    ));
    assert!(matches!(
        parse(&["print", "--file", "SKILL.md"]),
        SkillCommand::Print {
            file: Some(_),
            all: false
        }
    ));
    assert!(matches!(
        parse(&["print", "--all"]),
        SkillCommand::Print {
            file: None,
            all: true
        }
    ));
    assert!(fails(&["print", "--all", "--file", "SKILL.md"]));
}

#[test]
fn install_dir_writes_whole_wells_folder_and_reports_like_before() {
    let root = temp_dir("dir");
    let (path, state) = install_into_dir(&root, true).expect("dry");
    assert_eq!(state, DirState::Installed);
    assert!(!path.exists());
    assert_eq!(dir_status(&root).expect("status").1, "missing");
    assert_eq!(
        install_into_dir(&root, false).expect("real").1,
        DirState::Installed
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        super::legacy::EMBEDDED_SKILL_MD
    );
    assert_eq!(dir_status(&root).expect("status").1, "up_to_date");
    assert_eq!(
        install_into_dir(&root, false).expect("again").1,
        DirState::Unchanged
    );
    fs::write(&path, "# stale\n").expect("stale");
    assert_eq!(dir_status(&root).expect("status").1, "outdated");
    assert_eq!(
        install_into_dir(&root, false).expect("repair").1,
        DirState::Updated
    );
    assert!(install_into_dir(Path::new(""), false).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn print_payload_serves_main_one_reference_or_everything_and_rejects_escapes() {
    let main = print_payload(None, false).expect("main");
    assert_eq!(main, wells_core::skills::EMBEDDED_SKILL_MD.as_bytes());
    let api = print_payload(Some("references/api.md"), false).expect("api");
    assert_eq!(
        Some(api.as_slice()),
        wells_core::skills::wells_skill_text("references/api.md").map(str::as_bytes)
    );
    for bad in [
        "../SKILL.md",
        "references/../SKILL.md",
        "/etc/passwd",
        "nope.md",
    ] {
        let err = print_payload(Some(bad), false).expect_err(bad);
        assert!(err.contains("references/api.md"), "{err}");
    }
    let all = String::from_utf8(print_payload(None, true).expect("all")).expect("utf8");
    assert!(all.starts_with(wells_core::skills::EMBEDDED_SKILL_MD));
    for (rel, text) in wells_core::skills::WELLS_SKILL_FILES {
        assert!(all.contains(text), "{rel}");
    }
    assert!(all.contains("<!-- wells skill file: references/workflows.md -->"));
}

fn hermes_args(profile: &str) -> HermesArgs {
    HermesArgs {
        hermes_profile: Some(profile.to_owned()),
        hermes_root: None,
    }
}

#[test]
fn parses_hermes_target_flags() {
    assert!(matches!(
        parse(&["sync", "--only", "wells", "--target", "hermes", "--hermes-profile", "dev", "--dry-run"]),
        SkillCommand::Sync { target: SkillTarget::Hermes, hermes, dry_run: true, .. } if hermes == hermes_args("dev")
    ));
    assert!(matches!(
        parse(&["status", "--target", "hermes", "--hermes-profile", "dev", "--hermes-root", "/h", "--json"]),
        SkillCommand::Status { hermes, json: true, .. } if hermes.hermes_root.as_deref() == Some(Path::new("/h"))
    ));
    assert!(matches!(
        parse(&[
            "uninstall",
            "--target",
            "hermes",
            "--hermes-profile",
            "dev",
            "--dry-run"
        ]),
        SkillCommand::Uninstall {
            target: SkillTarget::Hermes,
            dry_run: true,
            json: false,
            ..
        }
    ));
    assert!(fails(&["uninstall", "--hermes-profile", "dev"]));
    assert!(fails(&[
        "sync",
        "--auto",
        "on",
        "--target",
        "hermes",
        "--hermes-profile",
        "dev"
    ]));
}

#[test]
fn hermes_flags_need_the_hermes_target() {
    let named = hermes_args("dev");
    assert_eq!(named.check_target(SkillTarget::Hermes), Ok(true));
    assert_eq!(
        HermesArgs::default().check_target(SkillTarget::All),
        Ok(false)
    );
    for target in [SkillTarget::All, SkillTarget::Claude] {
        assert!(named.check_target(target).is_err());
    }
    let root_only = HermesArgs {
        hermes_profile: None,
        hermes_root: Some(PathBuf::from("/h")),
    };
    assert!(root_only.check_target(SkillTarget::Codex).is_err());
}

#[test]
fn only_the_builtin_wells_skill_goes_to_hermes() {
    assert_eq!(check_only(&[]), Ok(()));
    assert_eq!(check_only(&["wells".to_owned()]), Ok(()));
    let err = check_only(&["wells".to_owned(), "deploy".to_owned()]).expect_err("custom");
    assert!(err.contains("`deploy`"), "{err}");
}

#[test]
fn next_steps_name_the_profile() {
    let named = next_steps("developer");
    assert!(named.contains("hermes -p developer curator lock wells"));
    assert!(named.contains("hermes -p developer skills list"));
    assert!(next_steps("default").contains(": hermes curator lock wells"));
}
