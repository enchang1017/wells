use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use wells_test_harness::TestSandbox;

use super::*;
use crate::keymap::ShortcutAction;

fn layouts_dir(sandbox: &TestSandbox) -> PathBuf {
    sandbox.root_dir().join("layouts")
}

fn write(dir: &Path, file: &str, body: &str) {
    fs::create_dir_all(dir).expect("mkdir");
    fs::write(dir.join(file), body).expect("write layout");
}

fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).expect("read layout")
}

fn mine(width: u32) -> String {
    format!(
        r#"{{"version":1,"name":"Mine","based_on":"Review",
            "docks":{{"left":{{"visible":false,"size":{width},"panels":["teams"]}}}}}}"#
    )
}

fn params(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn builtins_are_named_and_slot_based() {
    let names: Vec<&str> = builtin_profiles().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec![BUILTIN_DEFAULT, BUILTIN_FOCUS, BUILTIN_REVIEW]);
    let focus = builtin("focus").expect("case-insensitive");
    assert!(!focus.docks.left.visible && !focus.docks.right.visible);
    assert!(focus.docks.left.has_panel(PANEL_TEAMS));
    let review = builtin(BUILTIN_REVIEW).expect("review");
    assert!(review.docks.right.visible);
    assert!(review.docks.right.size > default_profile().docks.right.size);
    assert_eq!(
        review.docks.bottom.panels,
        vec![PANEL_QUICK_REPLY, "output"]
    );
    assert_eq!(review.docks.right.panels, vec!["inspector", "inbox"]);
}

#[test]
fn retired_git_panel_in_an_old_profile_loads_quietly_and_is_kept() {
    let registry = PanelRegistry::with_builtins();
    assert!(registry.get("git").is_none());
    let raw = r#"{"name":"Old","docks":{"right":{"panels":["inspector","git","inbox"]}}}"#;
    let parsed = parse_profile(raw, &registry).expect("parse");
    assert!(parsed.profile.docks.right.has_panel("git"));
    assert!(
        !parsed.notes.iter().any(|n| n.contains("`git`")),
        "{:?}",
        parsed.notes
    );
}

#[test]
fn parse_fills_missing_docks_from_origin_and_clamps_sizes() {
    let registry = PanelRegistry::with_builtins();
    let parsed = parse_profile(&mine(9000), &registry).expect("parse");
    let profile = parsed.profile;
    assert_eq!(profile.name, "Mine");
    assert_eq!(profile.docks.left.size, 480.0);
    assert!(!profile.docks.left.visible);
    assert_eq!(
        profile.docks.right,
        builtin(BUILTIN_REVIEW).unwrap().docks.right
    );
    assert!(parsed.notes.iter().any(|n| n.contains("docks.left.size")));
}

#[test]
fn parse_keeps_unknown_panels_and_fields_for_forward_compat() {
    let registry = PanelRegistry::with_builtins();
    let raw = r#"{"name":"Ext","theme_hint":"dark",
        "docks":{"right":{"panels":["inspector","ext:git.changes"],"collapsed":true},
                 "top":{"panels":["x"]}}}"#;
    let parsed = parse_profile(raw, &registry).expect("parse");
    assert!(parsed.profile.docks.right.has_panel("ext:git.changes"));
    assert!(parsed.notes.iter().any(|n| n.contains("ext:git.changes")));
    let json = parsed.profile.to_json_pretty().expect("json");
    for kept in ["theme_hint", "collapsed", "\"top\"", "ext:git.changes"] {
        assert!(json.contains(kept), "{kept} missing from {json}");
    }
    let again = parse_profile(&json, &registry).expect("round trip");
    assert_eq!(again.profile, parsed.profile);
}

#[test]
fn parse_rejects_structural_errors_with_clear_messages() {
    let registry = PanelRegistry::with_builtins();
    let cases = [
        ("{not json", "invalid layout JSON"),
        (r#"{"docks":{}}"#, "name must not be empty"),
        (r#"{"name":"  "}"#, "name must not be empty"),
        (r#"{"name":"A","version":2}"#, "newer Wells"),
        (r#"{"name":"A","version":0}"#, "unsupported layout version"),
        (
            r#"{"name":"A","docks":{"left":{"size":"wide"}}}"#,
            "invalid layout JSON",
        ),
        (
            r#"{"name":"A","docks":{"left":{"panels":[]},"right":{"panels":["teams"]}}}"#,
            "cannot be placed in the right dock",
        ),
        (
            r#"{"name":"A","docks":{"left":{"panels":["teams","teams"]}}}"#,
            "more than once",
        ),
        (
            r#"{"name":"A","docks":{"left":{"panels":["bad id"]}}}"#,
            "may only contain",
        ),
    ];
    for (raw, expected) in cases {
        let err = parse_profile(raw, &registry).expect_err(raw);
        assert!(err.contains(expected), "{raw}: {err}");
    }
}

#[test]
fn slugify_and_file_allocation_avoid_collisions() {
    assert_eq!(slugify("My Review  Layout!"), "my-review-layout");
    assert_eq!(slugify("工作"), "layout");
    assert_eq!(slugify("--a--"), "a");
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    write(&dir, "my-layout.json", r#"{"name":"Other"}"#);
    let mut store = ProfileStore::new(Some(dir.clone()));
    store.apply_scan(
        scan_dir(&dir).expect("scan"),
        &PanelRegistry::with_builtins(),
    );
    assert_eq!(store.allocate_file_name("My Layout"), "my-layout-2.json");
    write(&dir, "my-layout-2.json", "{}");
    assert_eq!(store.allocate_file_name("My Layout"), "my-layout-3.json");
}

#[test]
fn resolve_layouts_dir_honors_env_override_then_home() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert_eq!(
        resolve_layouts_dir_with_env(env(&[(ENV_WELLS_LAYOUTS_DIR, "/x/l"), ("HOME", "/h")])),
        Some(PathBuf::from("/x/l"))
    );
    assert_eq!(
        resolve_layouts_dir_with_env(env(&[(ENV_WELLS_LAYOUTS_DIR, " "), ("HOME", "/h")])),
        Some(PathBuf::from("/h/.config/wells/layouts"))
    );
    assert_eq!(resolve_layouts_dir_with_env(env(&[])), None);
}

#[test]
fn duplicate_creates_independent_user_copies() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    let mut profiles = LayoutProfiles::load(Some(dir.clone()), Some("Review"));
    let change = profiles.duplicate(None).expect("dup");
    assert!(change.message.contains("Review Copy"), "{}", change.message);
    assert_eq!(profiles.active_file(), Some("review-copy.json"));
    assert!(read(&dir, "review-copy.json").contains("\"based_on\": \"Review\""));

    profiles.duplicate(None).expect("second copy");
    assert_eq!(profiles.active_name(), "Review Copy Copy");
    profiles.switch(Some("Review Copy")).expect("switch");
    profiles
        .resize(DockSlot::Right, 500.0)
        .expect("resize first");
    let first = parse_profile(&read(&dir, "review-copy.json"), profiles.registry()).unwrap();
    let second = parse_profile(&read(&dir, "review-copy-copy.json"), profiles.registry()).unwrap();
    assert_eq!(first.profile.docks.right.size, 500.0);
    assert_eq!(second.profile.docks.right.size, 440.0);
    assert_eq!(builtin(BUILTIN_REVIEW).unwrap().docks.right.size, 440.0);

    let err = profiles.duplicate(Some("default")).expect_err("reserved");
    assert!(err.contains("already exists"), "{err}");
    let err = profiles.duplicate(Some("review copy")).expect_err("taken");
    assert!(err.contains("already exists"), "{err}");
}

#[test]
fn editing_a_builtin_auto_duplicates_and_reset_restores_origin() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    let mut profiles = LayoutProfiles::load(Some(dir.clone()), None);
    assert!(profiles.is_builtin_active());
    let change = profiles.resize(DockSlot::Left, 9999.0).expect("resize");
    assert!(
        change.message.contains("Default Copy"),
        "{}",
        change.message
    );
    assert!(change.message.contains("limited to"), "{}", change.message);
    assert!(!profiles.is_builtin_active());
    assert_eq!(profiles.active().docks.left.size, 480.0);
    assert_eq!(default_profile().docks.left.size, 252.0);

    let hide = profiles.toggle_panel(PANEL_TEAMS, None).expect("hide");
    assert!(hide.message.starts_with("Hid"), "{}", hide.message);
    assert!(profiles.active().docks.left.panels.is_empty());
    let show = profiles.toggle_panel(PANEL_TEAMS, None).expect("show");
    assert_eq!(show.reveal, Some(DockSlot::Left));

    let reset = profiles.reset().expect("reset");
    assert!(reset.apply_visibility);
    assert_eq!(profiles.active().docks, default_profile().docks);
    assert_eq!(profiles.active_name(), "Default Copy");
    let on_builtin = {
        profiles.switch(Some("Focus")).expect("focus");
        profiles.reset().expect("reset builtin")
    };
    assert!(on_builtin.message.contains("Restored built-in"));
}

#[test]
fn toggle_panel_validates_ids_and_docks() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let mut profiles = LayoutProfiles::load(Some(layouts_dir(&sandbox)), None);
    let err = profiles
        .toggle_panel("terminal", None)
        .expect_err("unknown");
    assert!(
        err.contains(
            "known: teams, inspector, quick_reply, spaces, agents, output, inbox, devtools"
        ),
        "{err}"
    );
    let err = profiles
        .toggle_panel(PANEL_TEAMS, Some(DockSlot::Right))
        .expect_err("dock");
    assert!(err.contains("cannot be placed"), "{err}");
    assert!(
        profiles.is_builtin_active(),
        "failed edits must not duplicate"
    );
    let err = profiles.resize(DockSlot::Left, f32::NAN).expect_err("nan");
    assert!(err.contains("positive"), "{err}");
}

#[test]
fn switching_cycles_and_reports_missing_layouts() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    write(&dir, "mine.json", &mine(300));
    let mut profiles = LayoutProfiles::load(Some(dir), Some("nope"));
    assert_eq!(profiles.active_name(), BUILTIN_DEFAULT);
    assert!(
        profiles
            .warnings()
            .iter()
            .any(|w| w.contains("“nope” was not found"))
    );
    let order: Vec<String> = (0..4)
        .map(|_| {
            profiles.switch(None).expect("cycle");
            profiles.active_name().to_owned()
        })
        .collect();
    assert_eq!(order, vec!["Focus", "Review", "Mine", "Default"]);
    let err = profiles.switch(Some("Missing")).expect_err("missing");
    assert!(
        err.contains("available: Default, Focus, Review, Mine"),
        "{err}"
    );
    let change = profiles.switch(Some(" mine ")).expect("by name");
    assert!(change.apply_visibility);
    assert_eq!(profiles.active().docks.left.size, 300.0);
}

#[test]
fn hot_reload_keeps_last_good_version_and_never_rewrites_broken_files() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    write(&dir, "mine.json", &mine(300));
    let mut profiles = LayoutProfiles::load(Some(dir.clone()), Some("Mine"));
    assert_eq!(profiles.reload(), ReloadOutcome::default());

    write(&dir, "mine.json", "{\"name\": \"Mine\", ");
    let outcome = profiles.reload();
    assert!(outcome.changed && !outcome.apply_visibility);
    assert!(outcome.message.unwrap().contains("mine.json is invalid"));
    assert_eq!(profiles.active().docks.left.size, 300.0);
    assert!(profiles.warnings()[0].contains("keeping the last good version"));
    let err = profiles.resize(DockSlot::Left, 200.0).expect_err("broken");
    assert!(err.contains("fix the file or run layout.reset"), "{err}");
    assert_eq!(read(&dir, "mine.json"), "{\"name\": \"Mine\", ");
    assert_eq!(
        profiles.reload(),
        ReloadOutcome::default(),
        "no repeat warning"
    );

    write(&dir, "mine.json", &mine(320));
    let outcome = profiles.reload();
    assert!(outcome.apply_visibility);
    assert_eq!(profiles.active().docks.left.size, 320.0);
    assert!(profiles.warnings().is_empty());

    fs::remove_file(dir.join("mine.json")).expect("rm");
    let outcome = profiles.reload();
    assert!(outcome.apply_visibility);
    assert_eq!(profiles.active_name(), BUILTIN_DEFAULT);
}

#[test]
fn new_invalid_files_and_name_conflicts_are_reported_not_loaded() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    write(&dir, "a.json", r#"{"name":"Dup"}"#);
    write(&dir, "b.json", r#"{"name":"dup"}"#);
    write(&dir, "c.json", r#"{"name":"Focus"}"#);
    write(&dir, "d.json", "[]");
    write(&dir, ".hidden.json", "garbage");
    let profiles = LayoutProfiles::load(Some(dir), None);
    let warnings = profiles.warnings().join("\n");
    assert!(
        warnings.contains("b.json: another layout file"),
        "{warnings}"
    );
    assert!(
        warnings.contains("c.json: the name “Focus” is reserved"),
        "{warnings}"
    );
    assert!(
        warnings.contains("d.json: invalid layout JSON"),
        "{warnings}"
    );
    assert!(!warnings.contains("hidden"), "{warnings}");
    let usable: Vec<String> = profiles
        .summaries()
        .into_iter()
        .filter(|s| !s.builtin && s.problem.is_none())
        .map(|s| s.name)
        .collect();
    assert_eq!(usable, vec!["Dup"]);
}

#[test]
fn delete_removes_user_copies_but_never_builtins() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    write(&dir, "mine.json", &mine(300));
    let mut profiles = LayoutProfiles::load(Some(dir.clone()), Some("Mine"));
    let err = profiles.delete("Default").expect_err("builtin");
    assert!(err.contains("cannot be deleted"), "{err}");
    let change = profiles.delete("mine").expect("delete");
    assert!(change.apply_visibility);
    assert_eq!(
        profiles.active_name(),
        BUILTIN_REVIEW,
        "falls back to origin"
    );
    assert!(!dir.join("mine.json").exists());
    assert!(profiles.delete("mine").is_err());
}

#[test]
fn writes_fail_cleanly_without_a_layouts_folder() {
    let mut profiles = LayoutProfiles::load(None, None);
    let err = profiles.duplicate(None).expect_err("no dir");
    assert!(err.contains("no layouts folder"), "{err}");
    assert!(profiles.is_builtin_active());
}

#[test]
fn registering_a_panel_revalidates_user_files() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = layouts_dir(&sandbox);
    write(
        &dir,
        "ext.json",
        r#"{"name":"Ext","docks":{"bottom":{"panels":["quick_reply","jobs"]}}}"#,
    );
    let mut profiles = LayoutProfiles::load(Some(dir), Some("Ext"));
    assert!(profiles.registry().get("jobs").is_none());
    let err = profiles
        .register_panel(PanelSpec::new("jobs", "Jobs", &[]))
        .expect_err("no docks");
    assert!(err.contains("at least one dock"), "{err}");
    profiles
        .register_panel(PanelSpec::new("jobs", "Jobs", &[DockSlot::Bottom]))
        .expect("register");
    assert!(
        profiles
            .register_panel(PanelSpec::new("jobs", "J", &[DockSlot::Left]))
            .is_err()
    );
    let change = profiles.toggle_panel("jobs", None).expect("hide jobs");
    assert!(change.message.starts_with("Hid Jobs"), "{}", change.message);
}

#[test]
fn run_layout_action_maps_parameters() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let mut profiles = LayoutProfiles::load(Some(layouts_dir(&sandbox)), None);
    let run = |profiles: &mut LayoutProfiles, action, pairs: &[(&str, &str)]| {
        run_layout_action(profiles, action, &params(pairs)).expect("layout action")
    };
    assert!(run_layout_action(&mut profiles, ShortcutAction::NewTab, &params(&[])).is_none());
    run(
        &mut profiles,
        ShortcutAction::LayoutSwitch,
        &[("name", "Focus")],
    )
    .expect("switch");
    assert_eq!(profiles.active_name(), BUILTIN_FOCUS);
    let err = run(
        &mut profiles,
        ShortcutAction::LayoutResize,
        &[("dock", "top"), ("size", "1")],
    )
    .expect_err("dock");
    assert!(err.contains("unknown dock"), "{err}");
    let err = run(
        &mut profiles,
        ShortcutAction::LayoutResize,
        &[("dock", "left")],
    )
    .expect_err("size");
    assert!(err.contains("`size`"), "{err}");
    run(
        &mut profiles,
        ShortcutAction::LayoutResize,
        &[("dock", "right"), ("size", "400")],
    )
    .expect("resize");
    assert_eq!(profiles.active().docks.right.size, 400.0);
    assert!(needs_parameters(
        ShortcutAction::LayoutTogglePanel,
        &params(&[])
    ));
    assert!(!needs_parameters(
        ShortcutAction::LayoutSwitch,
        &params(&[])
    ));
    assert!(is_layout_action(ShortcutAction::LayoutDelete));
}
