use serde_json::json;

use super::*;

fn spec_json(inputs: serde_json::Value) -> String {
    json!({"schema": 1, "title": "T", "recipe": "team.json", "inputs": inputs}).to_string()
}

fn spec(inputs: serde_json::Value) -> WorkflowSpec {
    parse_workflow_json(&spec_json(inputs)).expect("spec")
}

fn vars(pairs: &[(&str, &str)]) -> Inputs {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn workflow_json_defaults_and_fields_parse() {
    let spec = parse_workflow_json(
        r#"{"schema":1,"title":"Write","recipe":"team.json","worktree":"team","requires":["git","jira"],
            "inputs":[{"name":"task","required":true,"description":"What"}]}"#,
    )
    .expect("parse");
    assert_eq!(spec.worktree, WorktreeMode::Team);
    assert!(spec.requires(Requirement::Jira));
    assert_eq!(spec.input_labels(), "task*");
    let minimal =
        parse_workflow_json(r#"{"schema":1,"title":"x","recipe":"r.json"}"#).expect("min");
    assert_eq!(minimal.worktree, WorktreeMode::None);
    assert!(minimal.inputs.is_empty());
}

#[test]
fn workflow_json_errors_name_the_problem() {
    let cases = [
        (r#"{"schema":2,"title":"x","recipe":"r.json"}"#, "schema 2"),
        (r#"{"schema":1,"title":"x"}"#, "recipe"),
        (r#"{"schema":1,"title":"x","recipe":""}"#, "recipe"),
        (
            r#"{"schema":1,"title":"x","recipe":"../r.json"}"#,
            "inside the skill folder",
        ),
        (
            r#"{"schema":1,"title":"x","recipe":"/abs.json"}"#,
            "inside the skill folder",
        ),
        (r#"{"schema":1,"title":" ","recipe":"r.json"}"#, "title"),
        (
            r#"{"schema":1,"title":"x","recipe":"r.json","worktree":"each"}"#,
            "unknown variant",
        ),
        (
            r#"{"schema":1,"title":"x","recipe":"r.json","requires":["svn"]}"#,
            "unknown variant",
        ),
        (
            r#"{"schema":1,"title":"x","recipe":"r.json","extra":1}"#,
            "unknown field",
        ),
        (r#"not json"#, "not valid"),
    ];
    for (text, needle) in cases {
        let err = parse_workflow_json(text).expect_err(text);
        assert!(err.contains(needle), "{text}: {err}");
    }
}

#[test]
fn input_declarations_are_validated() {
    let cases = [
        (json!([{"name":"a"},{"name":"a"}]), "twice"),
        (json!([{"name":"Task"}]), "not a valid input name"),
        (json!([{"name":"1x"}]), "not a valid input name"),
        (json!([{"name":"slug"}]), "filled in by Wells"),
        (json!([{"name":"a","pattern":"("}]), "invalid pattern"),
        (json!([{"name":"a","choices":["x","x"]}]), "repeated choice"),
        (json!([{"name":"a","choices":["x",""]}]), "repeated choice"),
        (
            json!([{"name":"a","choices":["x"],"default":"y"}]),
            "default does not fit",
        ),
        (
            json!([{"name":"a","pattern":"^[0-9]$","default":"10"}]),
            "default does not fit",
        ),
        (json!([{"name":"a","bogus":true}]), "unknown field"),
    ];
    for (inputs, needle) in cases {
        let err = parse_workflow_json(&spec_json(inputs.clone())).expect_err("invalid");
        assert!(err.contains(needle), "{inputs}: {err}");
    }
}

#[test]
fn inputs_apply_required_default_choices_and_pattern() {
    let spec = spec(json!([
        {"name":"task","required":true},
        {"name":"agent","default":"codex","choices":["codex","claude"]},
        {"name":"rounds","default":"3","pattern":"^[1-9]$"},
        {"name":"note"}
    ]));
    let ok = resolve_inputs(&spec, &vars(&[("task", "  Fix it  ")])).expect("ok");
    assert_eq!(
        ok,
        vars(&[
            ("task", "Fix it"),
            ("agent", "codex"),
            ("rounds", "3"),
            ("note", "")
        ])
    );
    let blank = resolve_inputs(&spec, &vars(&[("task", "x"), ("agent", " ")])).expect("blank");
    assert_eq!(blank["agent"], "codex");
    let cases = [
        (vars(&[]), "missing required input `task`"),
        (vars(&[("task", "   ")]), "missing required input `task`"),
        (
            vars(&[("task", "x"), ("agent", "gemini")]),
            "must be one of codex, claude",
        ),
        (
            vars(&[("task", "x"), ("rounds", "12")]),
            "must match ^[1-9]$",
        ),
        (
            vars(&[("task", "x"), ("colour", "red")]),
            "unknown input `colour`",
        ),
    ];
    for (given, needle) in cases {
        let err = resolve_inputs(&spec, &given).expect_err("bad");
        assert!(err.contains(needle), "{given:?}: {err}");
    }
}

#[test]
fn input_args_parse_key_value_pairs_once() {
    let args = vec!["a=1".to_owned(), "b=x=y".to_owned(), "c=".to_owned()];
    assert_eq!(
        parse_input_args(&args).expect("ok"),
        vars(&[("a", "1"), ("b", "x=y"), ("c", "")])
    );
    for bad in [vec!["novalue"], vec!["=v"], vec!["a=1", "a=2"]] {
        let bad: Vec<String> = bad.into_iter().map(str::to_owned).collect();
        assert!(parse_input_args(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn slug_is_lowercase_alnum_bounded_and_never_empty() {
    assert_eq!(
        slugify("Add retry to the webhook sender"),
        "add-retry-to-the-webhook"
    );
    assert_eq!(slugify("  Fix: login (crash)!! "), "fix-login-crash");
    assert_eq!(slugify("日本語 only"), "only");
    assert_eq!(slugify("!!!"), "run");
    assert_eq!(slugify(""), "run");
    assert!(slugify(&"a-".repeat(40)).len() <= SLUG_MAX);
    assert!(!slugify(&"ab ".repeat(40)).ends_with('-'));
}

#[test]
fn slug_comes_from_task_then_first_required_input() {
    let with_task = spec(json!([{"name":"task","required":true}]));
    assert_eq!(slug_for(&with_task, &vars(&[("task", "Do X")])), "do-x");
    let symptom = spec(json!([{"name":"agents","default":"a"},{"name":"symptom","required":true}]));
    let inputs = vars(&[("symptom", "Crash on save"), ("agents", "a")]);
    assert_eq!(slug_for(&symptom, &inputs), "crash-on-save");
    assert_eq!(with_slug(&symptom, &inputs)["slug"], "crash-on-save");
}

#[test]
fn substitution_touches_only_string_values_once() {
    let value = json!({
        "name": "t-{{slug}}",
        "{{task}}": "key stays",
        "n": 3,
        "flag": true,
        "list": ["{{task}}", {"deep": "{{ task }}!"}],
        "open": "{{task"
    });
    let vars = vars(&[("task", "say {{slug}} \"hi\"\n\\"), ("slug", "s")]);
    let out = substitute(&value, &vars).expect("sub");
    assert_eq!(out["name"], "t-s");
    assert_eq!(out["{{task}}"], "key stays");
    assert_eq!(out["n"], 3);
    assert_eq!(out["list"][0], "say {{slug}} \"hi\"\n\\");
    assert_eq!(out["list"][1]["deep"], "say {{slug}} \"hi\"\n\\!");
    assert_eq!(out["open"], "{{task");
    let text = serde_json::to_string(&out).expect("json");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).expect("round trip"),
        out
    );
}

#[test]
fn unknown_variables_fail() {
    let err = substitute_str("hi {{who}}", &vars(&[])).expect_err("unknown");
    assert!(err.contains("unknown variable `{{who}}`"), "{err}");
    assert_eq!(substitute_str("plain", &vars(&[])).expect("plain"), "plain");
}

#[test]
fn frontmatter_is_removed_from_skill_bodies() {
    assert_eq!(strip_frontmatter("---\nname: x\n---\n\n# Body\n"), "# Body");
    assert_eq!(strip_frontmatter("# No front\n"), "# No front");
    assert_eq!(strip_frontmatter("---\nunterminated"), "---\nunterminated");
}
