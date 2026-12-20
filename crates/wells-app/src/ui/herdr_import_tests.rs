use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size,
};
use wells_core::migrate::{MigrateEnv, herdr_chord_to_wells, mapped_wells_actions};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use super::herdr_import::ImportConfirm;
use super::{HIT_TARGETS, WellsAppView};
use crate::keymap::{ActionRegistry, KeyChord, ShortcutAction};

const TEMPLATE: &str =
    "---\ndescription: Reviews code\ncommand: claude --model opus\n---\n\nReview it.\n";

struct Fixture {
    sandbox: TestSandbox,
    env: MigrateEnv,
}

impl Fixture {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().to_path_buf();
        fs::create_dir_all(root.join("herdr-core/templates")).expect("core");
        fs::create_dir_all(root.join("herdr-app")).expect("app");
        fs::create_dir_all(root.join("wells")).expect("wells");
        fs::write(root.join("herdr-core/templates/reviewer.md"), TEMPLATE).expect("template");
        fs::write(
            root.join("herdr-app/keys.json"),
            r#"{"global":{"cmd-d":"pane.split:right"}}"#,
        )
        .expect("keys");
        let lookup = root.clone();
        let env = MigrateEnv::from_lookup(sandbox.state_dir().to_path_buf(), None, move |key| {
            let at = |rel: &str| Some(lookup.join(rel).display().to_string());
            match key {
                "HOME" => at("home"),
                "WELLS_HERDR_CORE_DIR" => at("herdr-core"),
                "WELLS_HERDR_APP_DIR" => at("herdr-app"),
                "WELLS_TEMPLATES_DIR" => at("wells/templates"),
                "WELLS_PREFERENCES_PATH" => at("wells/preferences.json"),
                "WELLS_KEYMAP_PATH" => at("wells/keymap.json"),
                _ => None,
            }
        })
        .expect("env");
        Self { sandbox, env }
    }

    fn template(&self) -> PathBuf {
        self.env.wells.templates_dir.join("reviewer.md")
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
        let keymap = Some(env.wells.keymap_path.clone());
        let prefs = Some(env.wells.preferences_path.clone());
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test_with_preferences(
                runtime, None, keymap, prefs, window, cx,
            );
            view.enable_herdr_import(env, None);
            view.open_settings();
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1280.0), px(1800.0)));
        draw(vcx);
        (view, vcx)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let target = bounds(selector).unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(target.center(), Modifiers::none());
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

fn notice(view: &WellsAppView) -> String {
    view.herdr_import.notice.clone().unwrap_or_default()
}

#[test]
fn every_wells_target_of_the_herdr_mapping_exists_and_every_chord_parses() {
    for id in mapped_wells_actions() {
        assert!(
            ActionRegistry::by_id(&id).is_some(),
            "{id} is not a Wells action"
        );
    }
    let herdr = [
        "cmd-shift-t",
        "ctrl-alt-left",
        "cmd--",
        "cmd-+",
        "alt-esc",
        "cmd-return",
        "f12",
        "cmd-,",
        "cmd-shift-]",
        "ctrl-space",
        "cmd-backspace",
        "cmd-1",
        "shift-tab",
    ];
    for raw in herdr {
        let chord = herdr_chord_to_wells(raw).expect("convertible");
        assert!(
            KeyChord::parse(&chord).is_ok(),
            "{raw} -> {chord} does not parse"
        );
    }
}

#[test]
fn migrate_actions_are_registered_global_and_parameterless() {
    for id in [
        "migrate.herdr_preview",
        "migrate.herdr_apply",
        "migrate.rollback",
    ] {
        let spec = ActionRegistry::by_id(id).unwrap_or_else(|| panic!("{id}"));
        assert!(spec.params.is_empty());
        assert!(spec.default_chord.is_none());
    }
}

fn herdr_template_bytes(fixture: &Fixture) -> Vec<u8> {
    let path = fixture
        .sandbox
        .root_dir()
        .join("herdr-core/templates/reviewer.md");
    fs::read(path).expect("herdr template")
}

fn assert_action_only_asks(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        let none = BTreeMap::new();
        let result = v.run_migrate_action(ShortcutAction::MigrateHerdrApply, &none, cx);
        assert_eq!(result, Some(Ok(())));
        assert_eq!(v.herdr_import.confirm, Some(ImportConfirm::Apply));
    });
    draw(cx);
}

#[gpui::test]
fn import_and_undo_need_a_confirm_click(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let herdr_before = herdr_template_bytes(&fixture);
    let (view, cx) = fixture.open(cx);
    click(cx, "settings-herdr-open");
    wait_until(&view, cx, "plan", |v| v.herdr_import.plan.is_some());

    assert_action_only_asks(&view, cx);
    assert!(
        !fixture.template().exists(),
        "the action alone never writes"
    );
    click(cx, "settings-herdr-cancel");
    assert!(!fixture.template().exists());

    click(cx, "settings-herdr-apply");
    click(cx, "settings-herdr-confirm");
    wait_until(&view, cx, "import", |v| notice(v).starts_with("Imported 2"));
    assert!(fixture.template().exists());
    view.read_with(cx, |v, _| {
        let chord = v.keymap.primary_chord("pane.split_right");
        assert_eq!(
            chord.map(|c| c.to_config_string()).as_deref(),
            Some("cmd+d")
        );
    });

    wait_until(&view, cx, "undo button", |v| v.herdr_import.undo_available);
    click(cx, "settings-herdr-undo");
    assert!(fixture.template().exists(), "undo waits for confirm");
    click(cx, "settings-herdr-confirm");
    wait_until(&view, cx, "undo", |v| notice(v).starts_with("Undid"));
    assert!(!fixture.template().exists());
    assert!(!fixture.env.wells.keymap_path.exists());
    assert_eq!(herdr_template_bytes(&fixture), herdr_before);
}
