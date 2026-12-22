//! Pure action catalog, availability and parameter validation for desktop automation
//! (`wells desktop actions|run`, F41, ADR-0031).

use std::collections::BTreeMap;

use wells_protocol::JsonRpcError;
use wells_protocol::desktop::{DesktopActionInfo, DesktopActionParam, desktop_error_code};

use crate::keymap::{ActionContext, ActionRegistry, ActionSpec, EffectiveKeymap, ShortcutAction};

const MAX_PARAM_CHARS: usize = 512;
const MAX_DOCK_PX: f32 = 4096.0;

/// Snapshot of the UI facts that decide whether an action can run right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionEnvironment {
    pub blocking_overlay: Option<&'static str>,
    pub tab_count: usize,
    pub focused_session_live: bool,
}

/// An action that passed lookup, availability and parameter validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedAction {
    pub spec: &'static ActionSpec,
    pub params: BTreeMap<String, String>,
}

/// Returns `Err(reason)` when `spec` cannot run in `env`.
pub fn action_availability(spec: &ActionSpec, env: &ActionEnvironment) -> Result<(), String> {
    if spec.context != ActionContext::Global
        && let Some(overlay) = env.blocking_overlay
    {
        return Err(format!("close the open {overlay} first"));
    }
    let needs_live_session =
        spec.action.is_terminal_edit() || spec.action == ShortcutAction::ClearTerminal;
    if needs_live_session && !env.focused_session_live {
        return Err("the focused pane has no attached session".to_owned());
    }
    if let ShortcutAction::SelectTab(index) = spec.action
        && index > env.tab_count
    {
        return Err(format!(
            "the active Space has only {} tab(s)",
            env.tab_count
        ));
    }
    Ok(())
}

/// Describes every registered action with its live availability and effective shortcut.
pub fn describe_actions(
    keymap: &EffectiveKeymap,
    env: &ActionEnvironment,
) -> Vec<DesktopActionInfo> {
    ActionRegistry::all()
        .iter()
        .map(|spec| {
            let availability = action_availability(spec, env);
            DesktopActionInfo {
                id: spec.id.to_owned(),
                title: spec.title.to_owned(),
                description: spec.description.to_owned(),
                context: spec.context.label().to_lowercase(),
                params: spec
                    .params
                    .iter()
                    .map(|param| DesktopActionParam {
                        name: param.name.to_owned(),
                        kind: param.kind.to_owned(),
                        description: param.description.to_owned(),
                        required: param.required,
                    })
                    .collect(),
                shortcut: keymap
                    .primary_chord(spec.id)
                    .map(|chord| chord.to_config_string()),
                available: availability.is_ok(),
                unavailable_reason: availability.err(),
            }
        })
        .collect()
}

/// Looks up, checks availability of, and validates parameters for `action_id`.
pub fn prepare_action(
    action_id: &str,
    raw_params: &BTreeMap<String, String>,
    env: &ActionEnvironment,
) -> Result<PreparedAction, JsonRpcError> {
    let spec = ActionRegistry::by_id(action_id).ok_or_else(|| {
        JsonRpcError::new(
            desktop_error_code::UNKNOWN_ACTION,
            format!("unknown action `{action_id}` (run `wells desktop actions` to list them)"),
        )
    })?;
    let params = validate_params(spec, raw_params).map_err(|message| {
        JsonRpcError::new(
            desktop_error_code::INVALID_ACTION_PARAMS,
            format!("{action_id}: {message}"),
        )
    })?;
    action_availability(spec, env).map_err(|reason| {
        JsonRpcError::new(
            desktop_error_code::ACTION_UNAVAILABLE,
            format!("{action_id} is not available: {reason}"),
        )
    })?;
    Ok(PreparedAction { spec, params })
}

/// Validates caller parameters against the action's declared parameter specs.
pub fn validate_params(
    spec: &ActionSpec,
    raw: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    if let Some(unknown) = raw.keys().find(|key| {
        !spec
            .params
            .iter()
            .any(|param| param_matches(param.name, key))
    }) {
        let accepted: Vec<&str> = spec.params.iter().map(|param| param.name).collect();
        return Err(if accepted.is_empty() {
            format!("unknown parameter `{unknown}` (this action takes no parameters)")
        } else {
            format!(
                "unknown parameter `{unknown}` (accepted: {})",
                accepted.join(", ")
            )
        });
    }
    let mut validated = implied_params(spec);
    for param in spec.params.iter().filter(|p| p.name.ends_with(".*")) {
        for (key, value) in raw.iter().filter(|(k, _)| param_matches(param.name, k)) {
            let normalized = validate_kind(param.kind, value)
                .map_err(|message| format!("parameter `{key}`: {message}"))?;
            validated.insert(key.clone(), normalized);
        }
    }
    for param in spec.params.iter().filter(|p| !p.name.ends_with(".*")) {
        let Some(value) = raw.get(param.name) else {
            if param.required && !validated.contains_key(param.name) {
                return Err(format!("missing required parameter `{}`", param.name));
            }
            continue;
        };
        let normalized = validate_kind(param.kind, value)
            .map_err(|message| format!("parameter `{}`: {message}", param.name))?;
        if let Some(implied) = validated.get(param.name)
            && *implied != normalized
        {
            return Err(format!(
                "parameter `{}`={normalized} conflicts with {} (implies {implied})",
                param.name, spec.id
            ));
        }
        validated.insert(param.name.to_owned(), normalized);
    }
    Ok(validated)
}

fn param_matches(declared: &str, key: &str) -> bool {
    match declared.strip_suffix('*') {
        Some(prefix) => key.len() > prefix.len() && key.starts_with(prefix),
        None => declared == key,
    }
}

fn implied_params(spec: &ActionSpec) -> BTreeMap<String, String> {
    match spec.action {
        ShortcutAction::SelectTab(index) => {
            BTreeMap::from([("index".to_owned(), index.to_string())])
        }
        _ => BTreeMap::new(),
    }
}

fn validate_kind(kind: &str, value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if trimmed.chars().count() > MAX_PARAM_CHARS {
        return Err(format!("must be at most {MAX_PARAM_CHARS} characters"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("must not contain control characters".to_owned());
    }
    match kind {
        "1..9" => match trimmed.parse::<usize>() {
            Ok(index @ 1..=9) => Ok(index.to_string()),
            _ => Err(format!("expected an integer 1..9, got `{trimmed}`")),
        },
        "path" if !(trimmed.starts_with('/') || trimmed == "~" || trimmed.starts_with("~/")) => {
            Err(format!("expected an absolute path, got `{trimmed}`"))
        }
        "bool" => match trimmed {
            "true" | "false" => Ok(trimmed.to_owned()),
            _ => Err(format!("expected true or false, got `{trimmed}`")),
        },
        "int" => match trimmed.parse::<usize>() {
            Ok(value) if value <= 10_000 => Ok(value.to_string()),
            _ => Err(format!("expected a non-negative integer, got `{trimmed}`")),
        },
        "dock" => crate::layout_profiles::DockSlot::parse(trimmed)
            .map(|slot| slot.id().to_owned())
            .ok_or_else(|| format!("expected left, right or bottom, got `{trimmed}`")),
        "px" => match trimmed.parse::<f32>() {
            Ok(size) if size.is_finite() && size > 0.0 && size <= MAX_DOCK_PX => {
                Ok(trimmed.to_owned())
            }
            _ => Err(format!(
                "expected a size in pixels between 1 and {MAX_DOCK_PX}, got `{trimmed}`"
            )),
        },
        _ => Ok(trimmed.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn env() -> ActionEnvironment {
        ActionEnvironment {
            blocking_overlay: None,
            tab_count: 2,
            focused_session_live: true,
        }
    }

    fn spec(id: &str) -> &'static ActionSpec {
        ActionRegistry::by_id(id).expect(id)
    }

    #[test]
    fn unknown_action_maps_to_unknown_action_code() {
        let err = prepare_action("pane.explode", &BTreeMap::new(), &env()).expect_err("unknown");
        assert_eq!(err.code, desktop_error_code::UNKNOWN_ACTION);
        assert!(err.message.contains("wells desktop actions"));
    }

    #[test]
    fn required_params_are_enforced_and_trimmed() {
        let err = prepare_action("space.new", &BTreeMap::new(), &env()).expect_err("missing");
        assert_eq!(err.code, desktop_error_code::INVALID_ACTION_PARAMS);
        assert!(err.message.contains("missing required parameter `name`"));
        let ok = prepare_action("space.new", &params(&[("name", "  api ")]), &env()).expect("ok");
        assert_eq!(ok.params, params(&[("name", "api")]));
    }

    #[test]
    fn unknown_empty_and_control_params_are_rejected() {
        let err = validate_params(spec("pane.split_right"), &params(&[("x", "1")])).expect_err("x");
        assert!(err.contains("takes no parameters"), "{err}");
        let err =
            validate_params(spec("tab.rename"), &params(&[("titel", "a")])).expect_err("typo");
        assert!(err.contains("accepted: title"), "{err}");
        let err =
            validate_params(spec("tab.rename"), &params(&[("title", "  ")])).expect_err("empty");
        assert!(err.contains("must not be empty"), "{err}");
        let err = validate_params(spec("tab.rename"), &params(&[("title", "a\u{7}b")]))
            .expect_err("bell");
        assert!(err.contains("control characters"), "{err}");
        let long = "x".repeat(MAX_PARAM_CHARS + 1);
        let err =
            validate_params(spec("tab.rename"), &params(&[("title", &long)])).expect_err("long");
        assert!(err.contains("at most"), "{err}");
    }

    #[test]
    fn path_and_index_kinds_are_validated() {
        let err =
            validate_params(spec("session.new"), &params(&[("cwd", "rel/dir")])).expect_err("rel");
        assert!(err.contains("absolute path"), "{err}");
        assert!(validate_params(spec("session.new"), &params(&[("cwd", "~/src")])).is_ok());
        assert!(validate_params(spec("session.new"), &params(&[("cwd", "/tmp")])).is_ok());

        let implied = validate_params(spec("tab.select_2"), &BTreeMap::new()).expect("implied");
        assert_eq!(implied, params(&[("index", "2")]));
        assert!(validate_params(spec("tab.select_2"), &params(&[("index", "02")])).is_ok());
        let err = validate_params(spec("tab.select_2"), &params(&[("index", "3")]))
            .expect_err("conflict");
        assert!(err.contains("conflicts"), "{err}");
        let err =
            validate_params(spec("tab.select_2"), &params(&[("index", "10")])).expect_err("range");
        assert!(err.contains("1..9"), "{err}");
    }

    #[test]
    fn layout_dock_and_size_kinds_are_validated() {
        let ok = validate_params(
            spec("layout.resize"),
            &params(&[("dock", " Left "), ("size", "300")]),
        )
        .expect("ok");
        assert_eq!(ok, params(&[("dock", "left"), ("size", "300")]));
        let err = validate_params(
            spec("layout.resize"),
            &params(&[("dock", "top"), ("size", "300")]),
        )
        .expect_err("dock");
        assert!(err.contains("left, right or bottom"), "{err}");
        for bad in ["0", "-5", "wide", "NaN", "5000"] {
            let err = validate_params(
                spec("layout.resize"),
                &params(&[("dock", "left"), ("size", bad)]),
            )
            .expect_err(bad);
            assert!(err.contains("size in pixels"), "{bad}: {err}");
        }
        let err = prepare_action("layout.toggle_panel", &BTreeMap::new(), &env()).expect_err("p");
        assert_eq!(err.code, desktop_error_code::INVALID_ACTION_PARAMS);
        assert!(prepare_action("layout.switch", &BTreeMap::new(), &env()).is_ok());
    }

    #[test]
    fn availability_respects_overlays_sessions_and_tab_count() {
        let blocked = ActionEnvironment {
            blocking_overlay: Some("Settings"),
            ..env()
        };
        assert_eq!(
            action_availability(spec("pane.split_right"), &blocked),
            Err("close the open Settings first".to_owned())
        );
        assert!(action_availability(spec("app.settings"), &blocked).is_ok());

        let no_session = ActionEnvironment {
            focused_session_live: false,
            ..env()
        };
        assert!(action_availability(spec("terminal.clear"), &no_session).is_err());
        assert!(action_availability(spec("terminal.line_start"), &no_session).is_err());
        assert!(action_availability(spec("pane.split_right"), &no_session).is_ok());

        assert!(action_availability(spec("tab.select_2"), &env()).is_ok());
        let err = prepare_action("tab.select_3", &BTreeMap::new(), &env()).expect_err("tab 3");
        assert_eq!(err.code, desktop_error_code::ACTION_UNAVAILABLE);
        assert!(err.message.contains("only 2 tab(s)"), "{}", err.message);
    }

    #[test]
    fn params_are_validated_before_availability() {
        let blocked = ActionEnvironment {
            blocking_overlay: Some("Settings"),
            ..env()
        };
        let err = prepare_action("space.new", &BTreeMap::new(), &blocked).expect_err("params");
        assert_eq!(err.code, desktop_error_code::INVALID_ACTION_PARAMS);
    }

    #[test]
    fn describe_lists_every_registered_action_with_shortcut_and_reason() {
        let keymap = EffectiveKeymap::defaults();
        let listed = describe_actions(
            &keymap,
            &ActionEnvironment {
                tab_count: 1,
                ..env()
            },
        );
        assert_eq!(listed.len(), ActionRegistry::all().len());
        let split = listed
            .iter()
            .find(|a| a.id == "pane.split_right")
            .expect("split");
        assert!(split.available);
        assert_eq!(split.context, "terminal");
        assert!(split.shortcut.is_some());
        let select = listed
            .iter()
            .find(|a| a.id == "tab.select_2")
            .expect("tab 2");
        assert!(!select.available);
        assert!(select.unavailable_reason.is_some());
        let space = listed.iter().find(|a| a.id == "space.new").expect("space");
        assert_eq!(space.params[0].name, "name");
        assert!(space.params[0].required);
    }

    fn documented_action_ids(markdown: &str) -> Vec<String> {
        markdown
            .lines()
            .filter_map(|line| line.split_once("wells desktop run ").map(|(_, rest)| rest))
            .flat_map(|rest| {
                rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                    .filter(|word| word.contains('.') && !word.ends_with('.'))
                    .filter(|word| word.starts_with(|c: char| c.is_ascii_lowercase()))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|word| !word.ends_with(".png") && !word.ends_with(".md"))
            .collect()
    }

    #[test]
    fn action_ids_in_skill_and_migration_docs_exist_in_the_registry() {
        let docs = [
            include_str!("../../wells-core/assets/skills/wells/SKILL.md"),
            include_str!("../../../docs/herdr-migration.md"),
        ];
        let ids: Vec<String> = docs
            .iter()
            .flat_map(|md| documented_action_ids(md))
            .collect();
        assert!(
            ids.len() >= 10,
            "expected documented action ids, got {ids:?}"
        );
        let unknown: Vec<&String> = ids
            .iter()
            .filter(|id| crate::keymap::ActionRegistry::by_id(id).is_none())
            .collect();
        assert!(
            unknown.is_empty(),
            "documented action ids missing from ActionRegistry: {unknown:?}"
        );
    }

    #[test]
    fn git_workbench_actions_validate_bool_and_int_params() {
        let env = ActionEnvironment::default();
        let params = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        let commit = prepare_action("git.commit", &params(&[("amend", "true")]), &env);
        assert_eq!(commit.expect("amend").params["amend"], "true");
        let bad = prepare_action("git.commit", &params(&[("amend", "yes")]), &env);
        assert!(bad.expect_err("bool").message.contains("true or false"));
        let pop = prepare_action("git.stash_pop", &params(&[("index", "02")]), &env);
        assert_eq!(pop.expect("index").params["index"], "2");
        assert!(prepare_action("git.stash_pop", &params(&[("index", "-1")]), &env).is_err());
        assert!(prepare_action("git.switch_branch", &BTreeMap::new(), &env).is_err());
        let open = ActionRegistry::by_id("git.open_view").expect("open view");
        assert_eq!(
            open.default_chord
                .as_ref()
                .map(crate::keymap::KeyChord::to_config_string)
                .as_deref(),
            Some("cmd+shift+g")
        );
        for id in [
            "git.push",
            "git.create_pr",
            "git.discard",
            "git.delete_branch",
            "git.stash_drop",
        ] {
            assert!(
                ActionRegistry::by_id(id).is_some_and(|s| s.description.contains("app")),
                "{id}"
            );
        }
    }

    #[test]
    fn documented_action_ids_ignore_prose_and_paths() {
        let ids = documented_action_ids(
            "wells desktop run tab.new\nsee `wells desktop run pane.grow_split`, `pane.shrink_split` in Wells.app.\nwells desktop screenshot /tmp/a.png",
        );
        assert_eq!(ids, vec!["tab.new", "pane.grow_split", "pane.shrink_split"]);
    }
}
