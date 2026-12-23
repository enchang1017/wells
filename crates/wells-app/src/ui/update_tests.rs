use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::distribution::UpdateMode;
use wells_core::update::{
    DEFAULT_FEED, UpdateEnv, UpdateSettings, UpdateTools, load_update_settings,
};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_test_harness::{
    FakeApp, FakeRelease, TestSandbox, installed_version, write_fake_codesign,
};

use super::settings::SettingsSection;
use super::settings::test_support::click_in_settings;
use super::update_settings::update_feed_text;
use super::updates_ui::background_summary;
use super::{HIT_TARGETS, WellsAppView};

const SECTION: SettingsSection = SettingsSection::Updates;

struct Fixture {
    sandbox: TestSandbox,
    env: UpdateEnv,
    prefs: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().to_path_buf();
        let fake_bin = root.join("fake-bin");
        write_fake_codesign(&fake_bin).expect("codesign");
        let apps = root.join("Applications");
        fs::create_dir_all(&apps).expect("apps");
        FakeApp::new("0.1.0", "aaa").write(&apps).expect("app");
        let dist = root.join("dist");
        fs::create_dir_all(&dist).expect("dist");
        FakeRelease::publish(&FakeApp::new("0.2.0", "bbb"), &dist, false).expect("release");
        let env = UpdateEnv {
            config_dir: root.join("config"),
            state_dir: sandbox.state_dir().to_path_buf(),
            app: apps.join("Wells.app"),
            current_version: "0.1.0+aaa".to_owned(),
            tools: UpdateTools {
                search_path: format!("{}:/usr/bin:/bin", fake_bin.display()),
                timeout: Duration::from_secs(10),
            },
        };
        let settings = UpdateSettings {
            mode: UpdateMode::Manual,
            allow_network: false,
            feed: Some(dist.display().to_string()),
            ..UpdateSettings::default()
        };
        wells_core::update::save_update_settings(&env.config_dir, &settings).expect("settings");
        let prefs = env.config_dir.join("preferences.json");
        fs::write(&prefs, r#"{"version":1,"preferences":{"font_size_px":15}}"#).expect("prefs");
        Self {
            sandbox,
            env,
            prefs,
        }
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
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(runtime, None, window, cx);
            view.enable_updates(env, cx);
            view.open_settings_section(SECTION);
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1280.0), px(1600.0)));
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

fn notice(view: &WellsAppView) -> String {
    view.updates.notice.clone().unwrap_or_default()
}

#[gpui::test]
fn settings_change_the_policy_and_check_install_and_roll_back(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let prefs_before = fs::read(&fixture.prefs).expect("prefs");
    let (view, cx) = fixture.open(cx);
    wait_until(&view, cx, "installed version", |v| {
        v.updates
            .status
            .as_ref()
            .and_then(|s| s.app_version.as_deref())
            == Some("0.1.0+aaa")
    });

    click(&view, cx, "settings-update-mode-notify");
    click(&view, cx, "settings-update-network");
    let saved = load_update_settings(&fixture.env.config_dir).expect("saved");
    assert_eq!(saved.mode, UpdateMode::Notify);
    assert!(saved.allow_network);

    click(&view, cx, "settings-update-check");
    wait_until(&view, cx, "check", |v| {
        notice(v).contains("0.2.0+bbb is available")
    });
    assert!(
        cx.debug_bounds("update-banner").is_some(),
        "the banner announces the release"
    );
    assert_eq!(
        installed_version(&fixture.env.app).as_deref(),
        Some("0.1.0+aaa")
    );

    click(&view, cx, "settings-update-apply");
    wait_until(&view, cx, "install", |v| {
        notice(v).contains("Installed Wells 0.2.0+bbb")
    });
    assert_eq!(
        installed_version(&fixture.env.app).as_deref(),
        Some("0.2.0+bbb")
    );
    wait_until(&view, cx, "rollback button", |_| {
        bounds("settings-update-rollback").is_some()
    });

    click(&view, cx, "settings-update-rollback");
    wait_until(&view, cx, "rollback", |v| {
        notice(v).starts_with("Rolled back")
    });
    assert_eq!(
        installed_version(&fixture.env.app).as_deref(),
        Some("0.1.0+aaa")
    );
    assert_eq!(fs::read(&fixture.prefs).expect("prefs"), prefs_before);
}

#[gpui::test]
fn manual_mode_never_starts_a_background_check(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    cx.executor().advance_clock(Duration::from_secs(31));
    draw(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.updates.settings.mode, UpdateMode::Manual);
        assert!(v.updates.banner.is_none());
    });
    assert!(
        !fixture
            .env
            .state_dir
            .join("updates/last-check.json")
            .exists()
    );

    click(&view, cx, "settings-update-mode-notify");
    cx.executor().advance_clock(Duration::from_secs(31));
    wait_until(&view, cx, "background notify", |v| {
        v.updates.banner.is_some()
    });
    assert_eq!(
        installed_version(&fixture.env.app).as_deref(),
        Some("0.1.0+aaa")
    );
}

#[gpui::test]
fn the_banner_installs_an_ad_hoc_release_on_click(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    click(&view, cx, "settings-update-check");
    wait_until(&view, cx, "banner", |v| {
        v.updates
            .banner
            .as_ref()
            .is_some_and(|banner| banner.installable)
    });
    assert_eq!(
        installed_version(&fixture.env.app).as_deref(),
        Some("0.1.0+aaa"),
        "a background or user check never installs on its own"
    );

    view.update(cx, |v, cx| {
        v.close_overlays();
        cx.notify();
    });
    draw(cx);
    click(&view, cx, "update-banner-install");
    wait_until(&view, cx, "install from the banner", |v| {
        notice(v).contains("Installed Wells 0.2.0+bbb")
    });
    assert_eq!(
        installed_version(&fixture.env.app).as_deref(),
        Some("0.2.0+bbb")
    );
    view.read_with(cx, |v, _| {
        let banner = v.updates.banner.as_ref().expect("banner");
        assert!(!banner.installable);
        assert!(banner.text.contains("is installed"));
    });
}

#[test]
fn settings_describe_the_default_feed_and_background_checks() {
    let defaults = UpdateSettings::default();
    let feed = update_feed_text(&defaults);
    assert!(feed.contains(DEFAULT_FEED), "{feed}");
    assert!(feed.contains("default: latest GitHub release"));
    assert!(background_summary(&defaults).contains("background checks on"));
    let offline = UpdateSettings {
        allow_network: false,
        feed: Some("/opt/wells/dist".to_owned()),
        ..UpdateSettings::default()
    };
    assert_eq!(update_feed_text(&offline), "/opt/wells/dist");
    assert!(background_summary(&offline).contains("background network checks off"));
    let manual = UpdateSettings {
        mode: UpdateMode::Manual,
        ..UpdateSettings::default()
    };
    assert!(background_summary(&manual).contains("background checks off"));
}

#[derive(Default)]
struct FakeRelauncher {
    scheduled: std::cell::RefCell<Vec<(PathBuf, u32)>>,
    quits: std::cell::Cell<usize>,
}

impl crate::relaunch::Relauncher for FakeRelauncher {
    fn schedule(&self, app: &std::path::Path, pid: u32) -> Result<(), String> {
        self.scheduled.borrow_mut().push((app.to_path_buf(), pid));
        Ok(())
    }

    fn quit(&self, _cx: &mut gpui::App) {
        self.quits.set(self.quits.get() + 1);
    }
}

fn with_relauncher(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
) -> std::rc::Rc<FakeRelauncher> {
    let fake = std::rc::Rc::new(FakeRelauncher::default());
    let relauncher: std::rc::Rc<dyn crate::relaunch::Relauncher> = fake.clone();
    let state_dir = fixture.env.state_dir.clone();
    let app = fixture.env.app.clone();
    view.update(cx, |v, _| {
        v.enable_relaunch(state_dir, Some(app), Some(relauncher));
    });
    fake
}

#[gpui::test]
fn installing_restarts_into_the_new_app_and_keeps_state(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let fake = with_relauncher(&fixture, &view, cx);
    view.update(cx, |v, _| {
        v.state.history.query = "deploy".into();
        v.folded_teams.insert("team-a".into());
    });
    click(&view, cx, "settings-update-apply");
    wait_until(&view, cx, "relaunch", |_| fake.quits.get() == 1);
    assert_eq!(
        *fake.scheduled.borrow(),
        vec![(fixture.env.app.clone(), std::process::id())]
    );
    let saved = crate::relaunch::load_manifest(&fixture.env.state_dir)
        .expect("manifest")
        .expect("present");
    assert_eq!(saved.drafts.history_query, "deploy");
    assert!(saved.ui.folded_teams.contains("team-a"));
    assert_eq!(saved.ui.settings.as_deref(), Some("Updates"));
    assert!(saved.window.is_some());
}

#[gpui::test]
fn unsent_text_asks_before_restarting(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (view, cx) = fixture.open(cx);
    let fake = with_relauncher(&fixture, &view, cx);
    view.update(cx, |v, _| v.state.quick_reply = "half a reply".into());
    click(&view, cx, "settings-update-apply");
    wait_until(&view, cx, "confirm", |v| v.relaunch.prompt.is_some());
    view.update(cx, |v, cx| {
        v.close_overlays();
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("update-banner-later").is_some());
    assert_eq!(fake.quits.get(), 0, "nothing restarts without an answer");

    click(&view, cx, "update-banner-later");
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.relaunch.prompt,
            Some(super::relaunch_ui::RestartPrompt::Later)
        );
    });
    assert!(cx.debug_bounds("update-banner-later").is_none());
    click(&view, cx, "update-banner-restart");
    assert_eq!(fake.quits.get(), 1);
    let saved = crate::relaunch::load_manifest(&fixture.env.state_dir)
        .expect("manifest")
        .expect("present");
    assert_eq!(saved.drafts.quick_reply, "half a reply");
}

#[gpui::test]
fn a_fresh_window_restores_the_manifest_and_lists_what_is_missing(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (before, vcx) = fixture.open(cx);
    let manifest = before.update(vcx, |v, _| {
        v.state.quick_reply = "carry me".into();
        v.folded_teams.insert("team-b".into());
        v.space_modal.open = true;
        let mut m = v.capture_manifest();
        m.window = None;
        m
    });
    crate::relaunch::write_manifest(&fixture.env.state_dir, &manifest).expect("write");

    let state_dir = fixture.env.state_dir.clone();
    let (after, cx) = fixture.open(cx);
    after.update(cx, |v, cx| {
        v.close_overlays();
        v.enable_relaunch(state_dir.clone(), None, None);
        v.begin_restore(cx);
    });
    draw(cx);
    after.read_with(cx, |v, _| {
        assert_eq!(v.state.quick_reply, "carry me");
        assert!(v.folded_teams.contains("team-b"));
        assert!(v.settings_open);
        let missing = crate::relaunch::missing_items(&manifest, &v.capture_manifest());
        assert_eq!(missing, vec!["Space dialog".to_owned()]);
    });
    after.update(cx, |v, _| {
        v.state.daemon_connected = true;
        v.check_restore_now();
        v.poll_restore();
        assert_eq!(
            v.restore_report_text().as_deref(),
            Some("Wells restarted after the update, but could not restore: Space dialog")
        );
    });
    assert!(!crate::relaunch::manifest_path(&state_dir).exists());
    assert!(crate::relaunch::incomplete_manifest_path(&state_dir).exists());
}
