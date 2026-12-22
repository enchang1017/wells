use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::skills::{
    Scope, SkillsEnv, SyncRequest, TrustRecord, TrustStore, load_config, run_sync,
};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use crate::keymap::{ActionRegistry, ShortcutAction};
use crate::ui::WellsAppView;
use crate::ui::settings::SettingsSection;
use crate::ui::settings::test_support::{click_in_settings, target_bounds};

struct Fixture {
    sandbox: TestSandbox,
    env: SkillsEnv,
    repo: PathBuf,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}

fn skill_md(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\nBody\n")
}

impl Fixture {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().to_path_buf();
        let env = SkillsEnv {
            home: root.join("home"),
            personal_dir: root.join("config/skills"),
            config_path: root.join("config/skills.json"),
            state_dir: sandbox.state_dir().join("skills"),
        };
        fs::create_dir_all(&env.home).expect("home");
        let repo = root.join("repo");
        write(
            &env.personal_dir.join("notes/SKILL.md"),
            &skill_md("notes", "Notes v1"),
        );
        write(
            &repo.join(".wells/skills/deploy/SKILL.md"),
            &skill_md("deploy", "Deploy"),
        );
        Self { sandbox, env, repo }
    }

    fn global(&self, rel: &str, name: &str) -> PathBuf {
        self.env.home.join(rel).join(name)
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
        let runtime = RuntimePaths {
            socket_path: self.sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(self.sandbox.socket_path()),
            state_dir: self.sandbox.state_dir().to_path_buf(),
            log_dir: self.sandbox.log_dir().to_path_buf(),
        };
        let env = self.env.clone();
        let repo = self.repo.display().to_string();
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test_with_preferences(
                runtime, None, None, None, window, cx,
            );
            view.state.layout.active_space_mut().default_cwd = Some(repo);
            view.enable_skills(env, cx);
            view.open_settings_section(SettingsSection::Skills);
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1280.0), px(2400.0)));
        wait_until(&view, vcx, "snapshot", |v| {
            v.skills.snapshot.is_some() && !v.skills.loading
        });
        (view, vcx)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn click(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    click_in_settings(view, cx, selector);
    draw(cx);
}

fn wait_until(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    what: &str,
    check: impl Fn(&WellsAppView) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        draw(cx);
        if view.read_with(cx, |v, _| check(v)) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn idle(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    wait_until(view, cx, "idle", |v| {
        !v.skills.busy && !v.skills.loading && !v.skills.auto.running
    });
}

fn row_index(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    name: &str,
    scope: Scope,
) -> usize {
    view.read_with(cx, |v, _| {
        v.skills
            .rows()
            .iter()
            .position(|s| s.name == name && s.scope == scope)
            .unwrap_or_else(|| panic!("{name} row"))
    })
}

fn sync_all(fx: &Fixture) {
    let request = SyncRequest {
        project_root: Some(fx.repo.clone()),
        ..SyncRequest::default()
    };
    run_sync(&fx.env, &request).expect("sync");
}

#[gpui::test]
fn lists_three_layers_and_preview_writes_nothing_until_sync_now(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    draw(cx);
    assert!(target_bounds("settings-tab-skills").is_some());
    for id in [
        "skills-auto-sync",
        "skills-target-agents",
        "skills-target-claude",
        "skills-target-codex",
        "skills-target-agy",
        "skills-filter-project",
        "skills-add",
        "skills-open-folder",
        "skills-sync-preview",
    ] {
        assert!(target_bounds(id).is_some(), "{id}");
    }
    assert!(
        target_bounds("skills-auto-sync-status").is_none(),
        "auto-sync starts off"
    );
    let scopes: Vec<Scope> =
        view.read_with(cx, |v, _| v.skills.rows().iter().map(|s| s.scope).collect());
    assert!(
        scopes.contains(&Scope::Builtin)
            && scopes.contains(&Scope::Personal)
            && scopes.contains(&Scope::Project)
    );
    let project = row_index(&view, cx, "deploy", Scope::Project);
    assert!(target_bounds(&format!("skills-row-{project}")).is_some());
    assert!(target_bounds("skills-sync-confirm").is_none());

    click(&view, cx, "skills-sync-preview");
    wait_until(&view, cx, "preview", |v| v.skills.preview.is_some());
    assert!(
        !fx.global(".claude/skills", "notes").exists(),
        "preview never writes"
    );
    click(&view, cx, "skills-sync-confirm");
    idle(&view, cx);
    assert!(
        fx.global(".claude/skills", "notes")
            .join("SKILL.md")
            .exists()
    );
    assert!(
        !fx.repo.join(".claude/skills/deploy").exists(),
        "untrusted project skill is blocked"
    );

    click(&view, cx, "skills-filter-project");
    assert_eq!(view.read_with(cx, |v, _| v.skills.rows().len()), 1);
    assert!(target_bounds("skills-enable-0").is_some());
}

#[gpui::test]
fn desktop_sync_action_only_opens_the_preview(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    for id in ["skills.open", "skills.sync_preview", "skills.sync"] {
        let spec = ActionRegistry::by_id(id).unwrap_or_else(|| panic!("{id}"));
        assert!(spec.params.is_empty());
    }
    view.update(cx, |v, cx| {
        let result = v.run_skills_action(ShortcutAction::SkillsSync, &BTreeMap::new(), cx);
        assert_eq!(result, Some(Ok(())));
    });
    wait_until(&view, cx, "preview", |v| v.skills.preview.is_some());
    assert!(!fx.global(".claude/skills", "notes").exists());
    assert!(!fx.env.home.join(".claude").exists());
}

#[gpui::test]
fn review_and_trust_needs_confirm_and_remove_needs_a_second_click(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let (view, cx) = fx.open(cx);
    let project = row_index(&view, cx, "deploy", Scope::Project);
    click(&view, cx, &format!("skills-row-{project}"));
    click(&view, cx, "skills-trust");
    assert!(view.read_with(cx, |v, _| v.skills.trust_review));
    assert!(
        !fx.env.trust_path().exists(),
        "opening the review records nothing"
    );
    click(&view, cx, "skills-trust-confirm");
    idle(&view, cx);
    let store = TrustStore::load(&fx.env.trust_path()).expect("trust");
    assert_eq!(store.records.len(), 1);
    assert_eq!(store.records[0].name, "deploy");

    let personal = row_index(&view, cx, "notes", Scope::Personal);
    click(&view, cx, &format!("skills-row-{personal}"));
    assert!(target_bounds("skills-reveal").is_some());
    click(&view, cx, "skills-reveal");
    assert_eq!(
        view.read_with(cx, |v, _| v.skills.opened.last().cloned())
            .expect("opened")[0],
        "-R"
    );
    click(&view, cx, "skills-remove");
    assert!(
        fx.env.personal_dir.join("notes").exists(),
        "first click only asks"
    );
    click(&view, cx, "skills-remove-confirm");
    idle(&view, cx);
    assert!(!fx.env.personal_dir.join("notes").exists());
}

#[gpui::test]
fn auto_sync_updates_personal_copies_skips_edits_and_ignores_project(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let tree = wells_core::skills::scan_catalog(&fx.env, Some(&fx.repo))
        .find("deploy", Some(Scope::Project))
        .expect("deploy")
        .tree_sha256
        .clone();
    TrustStore::default()
        .trusted(TrustRecord {
            repo_root: fx.repo.clone(),
            name: "deploy".to_owned(),
            tree_sha256: tree,
            trusted_at_ms: 1,
        })
        .save(&fx.env.trust_path())
        .expect("trust");
    sync_all(&fx);
    let (view, cx) = fx.open(cx);
    click(&view, cx, "skills-auto-sync");
    idle(&view, cx);
    assert!(load_config(&fx.env.config_path).0.auto_sync_personal);
    assert!(target_bounds("skills-auto-sync-status").is_some());

    let claude_copy = fx.global(".claude/skills", "notes").join("SKILL.md");
    write(&claude_copy, "hand edit");
    let project_copy = fx.repo.join(".claude/skills/deploy/SKILL.md");
    let project_before = fs::read(&project_copy).expect("project copy");
    view.update(cx, |v, cx| v.skills_auto_tick(1_000, cx));
    write(
        &fx.env.personal_dir.join("notes/SKILL.md"),
        &skill_md("notes", "Notes v2 with more words"),
    );
    write(
        &fx.repo.join(".wells/skills/deploy/SKILL.md"),
        &skill_md("deploy", "Deploy v2"),
    );
    view.update(cx, |v, cx| v.skills_auto_tick(1_500, cx));
    view.update(cx, |v, cx| v.skills_auto_tick(2_000, cx));
    assert!(
        view.read_with(cx, |v, _| v.skills.auto.last_sync_ms.is_none()),
        "debounced"
    );
    view.update(cx, |v, cx| v.skills_auto_tick(4_000, cx));
    wait_until(&view, cx, "auto sync", |v| {
        v.skills.auto.last_sync_ms.is_some() && !v.skills.auto.running
    });

    let codex =
        fs::read_to_string(fx.global(".codex/skills", "notes").join("SKILL.md")).expect("codex");
    assert!(codex.contains("Notes v2"));
    assert_eq!(
        fs::read_to_string(&claude_copy).expect("claude"),
        "hand edit"
    );
    assert_eq!(fs::read(&project_copy).expect("project"), project_before);
    let skills_entries = |v: &WellsAppView| {
        v.panels
            .inbox
            .inbox
            .entries()
            .iter()
            .filter(|e| e.source == "skills")
            .map(|e| e.count)
            .sum::<u32>()
    };
    assert_eq!(view.read_with(cx, |v, _| skills_entries(v)), 1);
    assert_eq!(view.read_with(cx, |v, _| v.skills.auto.last_skipped), 1);

    write(&fx.env.personal_dir.join("notes/README.md"), "touch");
    view.update(cx, |v, cx| v.skills_auto_tick(5_000, cx));
    view.update(cx, |v, cx| v.skills_auto_tick(8_000, cx));
    idle(&view, cx);
    assert_eq!(
        view.read_with(cx, |v, _| skills_entries(v)),
        2,
        "content changed, so it is reported again"
    );
    view.update(cx, |v, cx| v.skills_auto_tick(9_000, cx));
    view.update(cx, |v, cx| v.skills_auto_tick(12_000, cx));
    idle(&view, cx);
    assert_eq!(view.read_with(cx, |v, _| skills_entries(v)), 2);
}

#[path = "tests_upgrade.rs"]
mod upgrade;
