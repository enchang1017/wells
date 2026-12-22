use std::collections::BTreeSet;

use wells_core::BINARY_VERSION;
use wells_core::skills::{PlacementFilter, SkillsConfig, TargetId, WELLS_SKILL_FILES, save_config};

use super::*;

const SKILL_0_2_0: &str =
    include_str!("../../../../wells-core/tests/fixtures/wells-skill-0.2.0.md");

fn wells_dir(fx: &Fixture, rel: &str) -> PathBuf {
    fx.global(rel, "wells")
}

fn plant_legacy(fx: &Fixture) {
    write(
        &wells_dir(fx, ".claude/skills").join("SKILL.md"),
        SKILL_0_2_0,
    );
}

fn sync_wells_to(fx: &Fixture, targets: &[TargetId]) {
    let request = SyncRequest {
        filter: PlacementFilter {
            only: BTreeSet::from(["wells".to_owned()]),
            targets: targets.iter().copied().collect(),
            ..PlacementFilter::default()
        },
        ..SyncRequest::default()
    };
    run_sync(&fx.env, &request).expect("sync wells");
}

fn show_workspace(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        v.close_overlays();
        cx.notify();
    });
    draw(cx);
}

fn banner_shown(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> bool {
    draw(cx);
    view.read_with(cx, |v, _| v.skills_upgrade_notice().is_some())
        && target_bounds("skills-update-banner-apply").is_some()
}

#[gpui::test]
fn outdated_copy_shows_banner_and_update_leaves_edited_copies_alone(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    plant_legacy(&fx);
    sync_wells_to(&fx, &[TargetId::Agents, TargetId::Codex, TargetId::Agy]);
    let codex = wells_dir(&fx, ".codex/skills").join("SKILL.md");
    write(&codex, "my codex notes");
    let (view, cx) = fx.open(cx);
    show_workspace(&view, cx);
    assert!(banner_shown(&view, cx));
    let text = view.read_with(cx, |v, _| v.skills_upgrade_notice().expect("notice").text());
    assert!(
        text.starts_with("Wells skill is out of date for Claude Code"),
        "{text}"
    );

    click(&view, cx, "skills-update-banner-apply");
    idle(&view, cx);
    for (rel, body) in WELLS_SKILL_FILES {
        let path = wells_dir(&fx, ".claude/skills").join(rel);
        assert_eq!(fs::read_to_string(&path).expect("updated"), *body);
    }
    assert_eq!(fs::read_to_string(&codex).expect("codex"), "my codex notes");
    assert!(!banner_shown(&view, cx));
}

#[gpui::test]
fn later_hides_banner_for_this_version_only(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    plant_legacy(&fx);
    let (view, cx) = fx.open(cx);
    show_workspace(&view, cx);
    assert!(banner_shown(&view, cx));
    click(&view, cx, "skills-update-banner-later");
    idle(&view, cx);
    assert_eq!(
        load_config(&fx.env.config_path)
            .0
            .skills_notice_dismissed_version
            .as_deref(),
        Some(BINARY_VERSION)
    );
    assert!(!banner_shown(&view, cx));
    assert_eq!(
        fs::read_to_string(wells_dir(&fx, ".claude/skills").join("SKILL.md")).expect("kept"),
        SKILL_0_2_0
    );

    let older = SkillsConfig::default().with_notice_dismissed("0.0.1");
    save_config(&fx.env.config_path, &older).expect("config");
    view.update(cx, |v, cx| v.refresh_skills(cx));
    idle(&view, cx);
    assert!(banner_shown(&view, cx), "a newer Wells asks again");
}

#[gpui::test]
fn never_installed_shows_no_banner_and_settings_install_writes_every_target(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    show_workspace(&view, cx);
    assert!(!banner_shown(&view, cx));
    view.update(cx, |v, cx| v.review_wells_skill(cx));
    draw(cx);
    click(&view, cx, "skills-wells-install-all");
    idle(&view, cx);
    for rel in [
        ".agents/skills",
        ".claude/skills",
        ".codex/skills",
        ".gemini/antigravity/skills",
    ] {
        assert!(
            wells_dir(&fx, rel).join("references/api.md").exists(),
            "{rel}"
        );
    }
    assert!(target_bounds("skills-wells-install-all").is_none());
}

#[gpui::test]
fn edited_copy_needs_confirm_before_backup_and_replace(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    sync_wells_to(&fx, &TargetId::ALL);
    let claude = wells_dir(&fx, ".claude/skills").join("SKILL.md");
    write(&claude, "my claude notes");
    let (view, cx) = fx.open(cx);
    show_workspace(&view, cx);
    assert!(!banner_shown(&view, cx), "only edited copies: no banner");
    view.update(cx, |v, cx| v.review_wells_skill(cx));
    draw(cx);
    click(&view, cx, "skills-wells-replace");
    assert_eq!(
        fs::read_to_string(&claude).expect("kept"),
        "my claude notes"
    );
    click(&view, cx, "skills-wells-replace-confirm");
    idle(&view, cx);
    assert_eq!(
        fs::read_to_string(&claude).expect("replaced"),
        wells_core::skills::EMBEDDED_SKILL_MD
    );
}
