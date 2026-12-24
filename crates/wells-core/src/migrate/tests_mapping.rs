use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::app_settings::plan_settings;
use super::core_config::plan_from_str;
use super::json_target::JsonFile;
use super::keys::{herdr_chord_to_wells, mapped_wells_actions, plan_keys};
use super::layout_port::LayoutView;
use super::paths::MigrateEnv;
use super::plan::{Change, Group, ItemStatus, PlanItem};
use super::spaces::{HerdrSpace, parse_herdr_spaces, plan_spaces};
use super::template_map::{command_argv, convert, parse_herdr_template};

fn status_of<'a>(items: &'a [PlanItem], key: &str) -> &'a PlanItem {
    items
        .iter()
        .find(|item| item.key == key)
        .unwrap_or_else(|| panic!("no item {key} in {items:#?}"))
}

fn env_with(home: &str) -> MigrateEnv {
    MigrateEnv::from_lookup(PathBuf::from("/state"), None, |key| {
        (key == "HOME").then(|| home.to_owned())
    })
    .expect("env")
}

#[test]
fn config_toml_keys_map_to_wells_or_explain_why_not() {
    let raw = "notes = true\ndraft_wait = 5\nshell = [\"nu\"]\nnotes_quiet = 2\nrestore_screen = true\nwait_timeout = 60\nfancy = 1\n[worktrees]\ndirectory = \"~/w\"\n";
    let items = plan_from_str(raw, "config.toml");
    assert_eq!(items.len(), 8);
    assert_eq!(
        status_of(&items, "config.toml:notes").status,
        ItemStatus::AlreadyPresent
    );
    for key in [
        "draft_wait",
        "shell",
        "notes_quiet",
        "restore_screen",
        "wait_timeout",
        "fancy",
        "worktrees",
    ] {
        let item = status_of(&items, &format!("config.toml:{key}"));
        assert_eq!(item.status, ItemStatus::Unsupported, "{key}");
        assert!(!item.reason.is_empty());
        assert!(item.change.is_none());
    }
    assert!(
        status_of(&items, "config.toml:draft_wait")
            .reason
            .contains("draft_wait_secs")
    );
    assert!(
        status_of(&items, "config.toml:shell")
            .reason
            .contains("wells run --")
    );
}

#[test]
fn config_toml_notes_false_and_bad_types_and_invalid_toml() {
    let off = plan_from_str("notes = false\n", "c");
    assert!(off[0].reason.contains("parent-notify"));
    let bad = plan_from_str("notes = \"yes\"\n", "c");
    assert!(bad[0].reason.contains("expected true or false"));
    let broken = plan_from_str("notes = = true", "c");
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].status, ItemStatus::Unsupported);
    assert!(broken[0].reason.contains("could not parse"));
}

#[test]
fn herdr_template_frontmatter_variants_parse() {
    let raw = "---\nname: reviewer\ndescription: \"Reviews: code\"\ncommand: claude --model opus\nmodel_hint: x\n---\n\nReview carefully.\n";
    let tpl = parse_herdr_template(raw).expect("parse");
    assert_eq!(tpl.description.as_deref(), Some("Reviews: code"));
    assert_eq!(tpl.unknown, vec!["model_hint".to_owned()]);
    assert_eq!(tpl.body, "Review carefully.");

    let block = "---\ndescription: |\n  line one\n  line two\ncommand:\n  - claude\n  - '--model'\n---\nBody\n";
    let tpl = parse_herdr_template(block).expect("block");
    assert_eq!(tpl.description.as_deref(), Some("line one\nline two"));
    assert_eq!(
        tpl.command,
        Some(super::template_map::CommandSpec::List(vec![
            "claude".into(),
            "--model".into()
        ]))
    );

    let folded = "---\ndescription: >\n  a\n  b\ncommand: [claude, \"--x\"]\n---\n";
    let tpl = parse_herdr_template(folded).expect("folded");
    assert_eq!(tpl.description.as_deref(), Some("a b"));

    let plain = parse_herdr_template("Just text\n").expect("plain");
    assert_eq!(plain.body, "Just text");
    assert!(parse_herdr_template("---\ncommand: x\nno end").is_err());
    assert!(parse_herdr_template("---\nnot a pair\n---\n").is_err());
}

#[test]
fn herdr_command_lines_become_argv_or_are_refused() {
    assert_eq!(
        command_argv("claude --model 'opus 4'").unwrap(),
        vec!["claude", "--model", "opus 4"]
    );
    assert_eq!(
        command_argv("FOO=1 codex --no-daemon").unwrap(),
        vec!["/usr/bin/env", "FOO=1", "codex", "--no-daemon"]
    );
    for bad in [
        "claude | tee x",
        "claude; rm",
        "echo $HOME",
        "a && b",
        "x > y",
        "`x`",
        "ls *",
    ] {
        assert!(command_argv(bad).is_err(), "{bad}");
    }
    assert!(command_argv("claude \"unterminated").is_err());
    assert!(command_argv("A=1 B=2").is_err());
    assert!(command_argv("   ").is_err());
}

#[test]
fn converted_template_round_trips_through_the_wells_parser() {
    let raw = "---\nname: r\ndescription: Says \"hi\" \\ back\ncommand: claude --append \"a b\"\n---\n\nLine 1\n\nLine 2\n";
    let target = Path::new("/w/templates/r.md");
    let (contents, dropped) = convert("r", raw, target).expect("convert");
    assert!(dropped.is_empty());
    let tpl = crate::templates::parse_markdown_template(
        &contents,
        "r",
        crate::templates::TemplateScope::Personal,
        target.to_path_buf(),
    )
    .expect("wells parse");
    assert_eq!(
        tpl.command,
        Some(vec!["claude".into(), "--append".into(), "a b".into()])
    );
    assert_eq!(tpl.description.as_deref(), Some("Says \"hi\" \\ back"));
    assert_eq!(tpl.body, "Line 1\n\nLine 2");
    assert!(convert("r", "---\ndescription: x\n---\nbody", target).is_err());
    assert!(convert("r", "---\ncommand: []\n---\nbody", target).is_err());
}

#[test]
fn settings_json_maps_font_size_and_sound_and_flags_the_rest() {
    let settings: Map<String, Value> = serde_json::from_value(json!({
        "font": "JetBrains Mono", "font_size": 15, "sounds": {"enabled": false, "done": "a.mp3"},
        "zoom": 1.2, "theme": "paper", "updates": "auto", "font_weight": 500, "mystery": true
    }))
    .unwrap();
    let items = plan_settings(&settings, &JsonFile::Missing, "s", "p");
    assert_eq!(
        status_of(&items, "settings.json:font").status,
        ItemStatus::Import
    );
    assert_eq!(
        status_of(&items, "settings.json:font_size").status,
        ItemStatus::Import
    );
    assert_eq!(
        status_of(&items, "settings.json:sounds.enabled").status,
        ItemStatus::Import
    );
    for key in [
        "sounds.done",
        "zoom",
        "theme",
        "updates",
        "font_weight",
        "mystery",
    ] {
        assert_eq!(
            status_of(&items, &format!("settings.json:{key}")).status,
            ItemStatus::Unsupported,
            "{key}"
        );
    }
    let Some(Change::Json { key, value, .. }) = &status_of(&items, "settings.json:font").change
    else {
        panic!("font change");
    };
    assert_eq!(
        (key.as_str(), value),
        ("font_family", &json!("JetBrains Mono"))
    );
}

#[test]
fn settings_compare_against_existing_preferences() {
    let settings: Map<String, Value> = serde_json::from_value(
        json!({"font_size": 15, "font": "Menlo", "sounds": {"enabled": true}}),
    )
    .unwrap();
    let prefs: Map<String, Value> = serde_json::from_value(json!({
        "version": 1, "preferences": {"font_size_px": 15.0, "font_family": "SF Mono"}
    }))
    .unwrap();
    let items = plan_settings(&settings, &JsonFile::Present(prefs), "s", "p");
    assert_eq!(
        status_of(&items, "settings.json:font_size").status,
        ItemStatus::AlreadyPresent
    );
    let font = status_of(&items, "settings.json:font");
    assert_eq!(font.status, ItemStatus::Conflict);
    assert!(font.overwritable);
    assert_eq!(
        status_of(&items, "settings.json:sounds.enabled").status,
        ItemStatus::Import
    );

    let too_big: Map<String, Value> = serde_json::from_value(json!({"font_size": 40})).unwrap();
    let items = plan_settings(&too_big, &JsonFile::Missing, "s", "p");
    assert_eq!(items[0].status, ItemStatus::Unsupported);

    let broken = plan_settings(&settings, &JsonFile::Unreadable("bad".into()), "s", "p");
    assert!(
        broken
            .iter()
            .all(|i| i.status == ItemStatus::Conflict && !i.overwritable)
    );
}

#[test]
fn herdr_chords_convert_to_wells_syntax() {
    let cases = [
        ("cmd-shift-t", "cmd+shift+t"),
        ("ctrl-alt-left", "ctrl+alt+left"),
        ("shift-cmd-]", "cmd+shift+]"),
        ("cmd--", "cmd+minus"),
        ("cmd-+", "cmd+plus"),
        ("option-esc", "alt+escape"),
        ("secondary-k", "cmd+k"),
        ("f5", "f5"),
        ("cmd-return", "cmd+enter"),
    ];
    for (herdr, wells) in cases {
        assert_eq!(herdr_chord_to_wells(herdr).as_deref(), Ok(wells), "{herdr}");
    }
    for bad in [
        "ctrl-b c",
        "fn-left",
        "cmd-pagedown",
        "ctrl-home",
        "hyper-k",
        "cmd-",
    ] {
        assert!(herdr_chord_to_wells(bad).is_err(), "{bad}");
    }
}

#[test]
fn keys_json_maps_commands_and_reports_everything_else() {
    let sections: Map<String, Value> = serde_json::from_value(json!({
        "global": {
            "cmd-t": "tab.new", "cmd-d": "pane.split:right", "cmd-3": "tab.select:3",
            "cmd-shift-d": "pane.split:down", "cmd-e": "layout.switch", "cmd-k": {"command": "layout.resize", "args": {}},
            "cmd-n": "tab.new", "cmd-pageup": "tab.prev"
        },
        "terminal": {"ctrl-left": "send:\u{1b}b", "ctrl-1": "terminal", "cmd-f": "terminal.search"},
        "layout:terminals": {"cmd-j": "space.next"},
        "mod:editor": {"cmd-s": "editor.save"},
        "weird": 3
    }))
    .unwrap();
    let items = plan_keys(&sections, &JsonFile::Missing, "k", "keymap");
    let import = |key: &str| status_of(&items, key).status == ItemStatus::Import;
    assert!(import("keys.json:global:cmd-d"));
    assert!(import("keys.json:global:cmd-3"));
    assert!(import("keys.json:global:cmd-shift-d"));
    assert!(import("keys.json:terminal:cmd-f"));
    let tab_new = ["keys.json:global:cmd-n", "keys.json:global:cmd-t"];
    let imported_tab_new = tab_new.iter().filter(|key| import(key)).count();
    assert_eq!(imported_tab_new, 1, "one shortcut per Wells action");
    for key in [
        "keys.json:global:cmd-e",
        "keys.json:global:cmd-k",
        "keys.json:global:cmd-pageup",
        "keys.json:terminal:ctrl-left",
        "keys.json:terminal:ctrl-1",
        "keys.json:layout:terminals:cmd-j",
        "keys.json:mod:editor:cmd-s",
        "keys.json:weird",
    ] {
        assert_eq!(
            status_of(&items, key).status,
            ItemStatus::Unsupported,
            "{key}"
        );
    }
}

#[test]
fn keys_compare_against_existing_wells_overrides() {
    let sections: Map<String, Value> = serde_json::from_value(json!({
        "global": {"cmd-shift-t": "tab.new", "cmd-w": "tab.close", "cmd-b": "agent.next"}
    }))
    .unwrap();
    let keymap: Map<String, Value> = serde_json::from_value(json!({
        "version": 1, "bindings": {"tab.new": "CMD+SHIFT+T", "tab.close": "cmd+shift+w"}
    }))
    .unwrap();
    let items = plan_keys(&sections, &JsonFile::Present(keymap), "k", "keymap");
    assert_eq!(
        status_of(&items, "keys.json:global:cmd-shift-t").status,
        ItemStatus::AlreadyPresent
    );
    let close = status_of(&items, "keys.json:global:cmd-w");
    assert_eq!(close.status, ItemStatus::Conflict);
    assert!(close.overwritable);
    assert_eq!(
        status_of(&items, "keys.json:global:cmd-b").status,
        ItemStatus::Import
    );
}

#[test]
fn mapped_actions_cover_tab_selection() {
    let actions = mapped_wells_actions();
    assert!(actions.contains(&"tab.select_9".to_owned()));
    assert!(actions.contains(&"pane.split_right".to_owned()));
}

#[test]
fn herdr_spaces_parse_from_several_outer_shapes() {
    let array = r#"[{"name":"api","folder":"/w/api","tabs":[{"terminals":[{},{}]}]}]"#;
    let object = r#"{"spaces":[{"name":"api","named":false,"folder":"/w/api","machine":null,"tabs":[{"panes":3}]}]}"#;
    let nested = r#"{"window":{"layout":{"spaces":[{"name":"x","folder":"","machine":"vps"}]}}}"#;
    let a = parse_herdr_spaces(array).unwrap();
    assert_eq!(a[0].terminals, 2);
    assert!(a[0].named);
    let o = parse_herdr_spaces(object).unwrap();
    assert!(!o[0].named);
    assert_eq!(o[0].terminals, 3);
    let n = parse_herdr_spaces(nested).unwrap();
    assert_eq!(n[0].machine.as_deref(), Some("vps"));
    assert!(parse_herdr_spaces("spaces > tabs").is_err());
    assert!(parse_herdr_spaces(r#"{"tabs":[]}"#).is_err());
}

fn herdr_space(name: &str, folder: Option<&str>, machine: Option<&str>) -> HerdrSpace {
    HerdrSpace {
        name: name.to_owned(),
        named: !name.is_empty(),
        folder: folder.map(str::to_owned),
        machine: machine.map(str::to_owned),
        terminals: 2,
    }
}

fn ready(document: Value) -> LayoutView {
    LayoutView::Ready {
        revision: 4,
        document,
    }
}

#[test]
fn spaces_plan_against_the_shared_layout() {
    let env = env_with("/Users/me");
    let doc = json!({"schema_version": 1, "spaces": [
        {"id": "space-1", "name": "", "default_cwd": "/w/api/", "tabs": []},
        {"id": "space-2", "name": "r", "machine": "vps", "default_cwd": "/w/web", "tabs": []}
    ]});
    let spaces = vec![
        herdr_space("api", Some("/w/api"), None),
        herdr_space("web", Some("/w/web"), None),
        herdr_space("", Some("~/notes"), None),
        herdr_space("remote", Some("/srv"), Some("vps")),
        herdr_space("nofolder", None, None),
        herdr_space("web again", Some("/w/web/"), None),
    ];
    let items = plan_spaces(&env, &spaces, &ready(doc), "f", 7);
    assert_eq!(items[0].status, ItemStatus::AlreadyPresent);
    assert!(
        items[0]
            .reason
            .contains("2 terminals stay running in Herdr")
    );
    assert_eq!(items[1].status, ItemStatus::Import);
    assert_eq!(items[2].status, ItemStatus::Import);
    assert_eq!(items[2].key, "space 3");
    let Some(Change::Space(space)) = &items[2].change else {
        panic!("space change")
    };
    assert_eq!(space["default_cwd"], json!("/Users/me/notes"));
    assert_eq!(space["name"], json!(""));
    assert_eq!(items[3].status, ItemStatus::Unsupported);
    assert_eq!(items[4].status, ItemStatus::Unsupported);
    assert_eq!(items[5].status, ItemStatus::AlreadyPresent);
}

#[test]
fn spaces_are_refused_without_a_usable_shared_layout() {
    let env = env_with("/h");
    let spaces = vec![herdr_space("api", Some("/w/api"), None)];
    let views = [
        LayoutView::Unavailable("the Wells daemon is not running".into()),
        LayoutView::Empty,
        ready(json!({"schema_version": 9, "spaces": []})),
        ready(json!({"tabs": []})),
    ];
    for view in views {
        let items = plan_spaces(&env, &spaces, &view, "f", 1);
        assert_eq!(items[0].status, ItemStatus::Unsupported, "{view:?}");
        assert!(items[0].change.is_none());
    }
}

#[test]
fn imported_ids_use_a_tag_no_client_uses() {
    let doc = json!({"spaces": [{"id": format!("space-{}", (5u64 << 32) | 1), "tabs": [
        {"id": (6u64 << 32) | 2, "root": {"kind": "leaf", "pane_id": (7u64 << 32) | 3}}
    ]}]});
    for seed in [4u64, 5, 6, 0xFFFFF + 5] {
        let env = env_with("/h");
        let items = plan_spaces(
            &env,
            &[herdr_space("a", Some("/a"), None)],
            &ready(doc.clone()),
            "f",
            seed,
        );
        let Some(Change::Space(space)) = &items[0].change else {
            panic!("change")
        };
        let tab = space["tabs"][0]["id"].as_u64().unwrap();
        let tag = tab >> 32;
        assert!(![0, 5, 6, 7].contains(&tag), "seed {seed} gave tag {tag}");
        assert!(tab < 1u64 << 52);
    }
}

#[test]
fn missing_spaces_file_explains_how_to_make_one() {
    let env = env_with("/h");
    let items = super::spaces::plan(&env, &LayoutView::Empty, 1);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].group, Group::Spaces);
    assert!(items[0].reason.contains("herdr-app ls"));
}
