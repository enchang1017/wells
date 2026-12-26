use super::*;
use wells_test_harness::TestSandbox;

fn policy(allow_mutate: bool) -> ToolPolicy {
    ToolPolicy {
        allow_mutate,
        agents: vec!["claude".to_owned(), "codex".to_owned()],
        roots: RootLimit::default(),
    }
}

fn names(policy: &ToolPolicy) -> Vec<String> {
    list_tools(policy)["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name").to_owned())
        .collect()
}

fn invalid(name: &str, args: Value) -> String {
    match parse_call(name, args.clone(), &policy(true)) {
        Err(CallError::InvalidArguments(reason)) => reason,
        other => panic!("{name} {args} should be invalid, got {other:?}"),
    }
}

#[test]
fn read_only_mode_lists_exactly_the_read_only_tools() {
    assert_eq!(names(&policy(false)), READ_ONLY_TOOLS);
}

#[test]
fn mutate_mode_adds_four_tools() {
    assert_eq!(
        names(&policy(true))[5..],
        ["wells_dispatch", "wells_send", "wells_ack", "wells_close"]
    );
}

#[test]
fn hidden_and_unknown_tools_are_indistinguishable() {
    for name in [
        "wells_dispatch",
        "wells_send",
        "wells_ack",
        "wells_close",
        "wells_exec",
    ] {
        assert_eq!(
            parse_call(name, json!({}), &policy(false)),
            Err(CallError::UnknownTool(name.to_owned()))
        );
    }
    for name in ["wells_exec", "wells_keys", "wells_reply", ""] {
        assert_eq!(
            parse_call(name, json!({}), &policy(true)),
            Err(CallError::UnknownTool(name.to_owned()))
        );
    }
}

#[test]
fn schemas_are_closed_and_annotated() {
    let listed = list_tools(&policy(true));
    for tool in listed["tools"].as_array().expect("tools array") {
        let name = tool["name"].as_str().expect("tool name");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
        assert_eq!(
            tool["annotations"]["readOnlyHint"],
            READ_ONLY_TOOLS.contains(&name),
            "{name}"
        );
        assert_eq!(
            tool["annotations"]["destructiveHint"],
            name == "wells_close",
            "{name}"
        );
    }
    assert_eq!(
        listed["tools"][5]["inputSchema"]["properties"]["agent"]["enum"],
        json!(["claude", "codex"])
    );
}

#[test]
fn events_description_says_it_cannot_wake_hermes() {
    let listed = list_tools(&policy(false));
    assert!(
        listed["tools"][4]["description"]
            .as_str()
            .expect("description")
            .contains("cannot wake Hermes")
    );
}

#[test]
fn every_tool_rejects_unknown_fields() {
    let task = json!({ "task": "t", "extra": 1 });
    for (name, args) in [
        ("wells_discover", json!({ "extra": 1 })),
        ("wells_tasks", json!({ "extra": 1 })),
        ("wells_task", task.clone()),
        ("wells_read", task.clone()),
        ("wells_events", json!({ "follow": true })),
        (
            "wells_dispatch",
            json!({ "name": "n", "cwd": "/", "agent": "claude", "message": "m", "command": ["sh"] }),
        ),
        (
            "wells_send",
            json!({ "task": "t", "text": "x", "allow_while_blocked": true }),
        ),
        ("wells_ack", json!({ "seq": 1, "extra": 1 })),
        ("wells_close", task),
    ] {
        assert!(invalid(name, args).contains("unknown field"), "{name}");
    }
}

#[test]
fn read_defaults_and_bounds() {
    let read = |args| parse_call("wells_read", args, &policy(false));
    let expected = |lines| {
        Ok(ToolCall::Read {
            task: "t".to_owned(),
            lines,
        })
    };
    assert_eq!(read(json!({ "task": "t" })), expected(DEFAULT_READ_LINES));
    assert_eq!(read(json!({ "task": "t", "lines": 500 })), expected(500));
    for lines in [json!(0), json!(501), json!(-1), json!("5"), json!(1.5)] {
        invalid("wells_read", json!({ "task": "t", "lines": lines }));
    }
}

#[test]
fn events_defaults_and_bounds() {
    let events = |args| parse_call("wells_events", args, &policy(false));
    let expected = |since, limit, wait_ms| {
        Ok(ToolCall::Events {
            since,
            limit,
            wait_ms,
        })
    };
    assert_eq!(
        events(json!({})),
        expected(EventCursor::Acked, limits::EVENTS_LIMIT_DEFAULT, 0)
    );
    assert_eq!(
        events(json!({ "since": "acked", "limit": 200, "wait_ms": 30000 })),
        expected(EventCursor::Acked, 200, 30_000)
    );
    assert_eq!(
        events(json!({ "since": 0, "limit": 1 })),
        expected(EventCursor::Seq(0), 1, 0)
    );
    for args in [
        json!({ "limit": 0 }),
        json!({ "limit": 201 }),
        json!({ "wait_ms": 30001 }),
        json!({ "wait_ms": -1 }),
        json!({ "since": "latest" }),
        json!({ "since": -1 }),
    ] {
        invalid("wells_events", args);
    }
}

#[test]
fn dispatch_accepts_listed_agents_and_resolves_cwd() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let args = json!({
        "name": "n", "cwd": sandbox.root_dir(), "agent": "codex", "message": "fix", "client_task_id": "t-1"
    });
    assert_eq!(
        parse_call("wells_dispatch", args, &policy(true)),
        Ok(ToolCall::Dispatch {
            name: "n".to_owned(),
            cwd: sandbox.root_dir().canonicalize().expect("canonical"),
            agent: "codex".to_owned(),
            message: "fix".to_owned(),
            client_task_id: Some("t-1".to_owned()),
        })
    );
}

#[test]
fn dispatch_rejects_shell_and_unlisted_agents() {
    for agent in ["shell", "Shell", "bash", "/bin/sh", "claude ", ""] {
        let reason = invalid(
            "wells_dispatch",
            json!({ "name": "n", "cwd": "/", "agent": agent, "message": "m" }),
        );
        assert!(reason.contains("claude, codex"), "{agent}");
    }
}

#[test]
fn dispatch_enforces_the_root_limit() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let limited = ToolPolicy {
        roots: RootLimit::new(&[sandbox.state_dir().to_path_buf()]).expect("limit"),
        ..policy(true)
    };
    let args = json!({ "name": "n", "cwd": sandbox.log_dir(), "agent": "claude", "message": "m" });
    assert!(matches!(
        parse_call("wells_dispatch", args, &limited),
        Err(CallError::InvalidArguments(reason)) if reason.contains("--root")
    ));
}

#[test]
fn text_limits_apply_to_messages_and_ids() {
    let send = |text: &str, id: &str| json!({ "task": "t", "text": text, "client_msg_id": id });
    let longest = "x".repeat(limits::TEXT_MAX_BYTES);
    assert!(parse_call("wells_send", send(&longest, "c"), &policy(true)).is_ok());
    invalid("wells_send", send(&format!("{longest}x"), "c"));
    invalid("wells_send", send("  \n", "c"));
    invalid("wells_send", send("a\0b", "c"));
    invalid("wells_send", send("ok", ""));
    invalid("wells_send", send("ok", &"x".repeat(MAX_ID_BYTES + 1)));
    invalid("wells_task", json!({ "task": "" }));
    invalid("wells_task", json!({}));
}

#[test]
fn only_mutation_tools_are_mutations() {
    let close = parse_call("wells_close", json!({ "task": "t" }), &policy(true));
    let ack = parse_call("wells_ack", json!({ "seq": 4 }), &policy(true));
    assert!(close.expect("close").is_mutation());
    assert!(ack.expect("ack").is_mutation());
    for call in [
        ToolCall::Discover,
        ToolCall::Tasks {
            include_closed: true,
        },
    ] {
        assert!(!call.is_mutation());
    }
}

#[test]
fn tasks_can_include_closed_ones() {
    let tasks = |args| parse_call("wells_tasks", args, &policy(false));
    let expected = |include_closed| Ok(ToolCall::Tasks { include_closed });
    assert_eq!(tasks(json!({})), expected(false));
    assert_eq!(tasks(json!({ "include_closed": true })), expected(true));
}

#[test]
fn dispatch_requires_a_name() {
    let args = json!({ "cwd": "/", "agent": "claude", "message": "m" });
    assert!(invalid("wells_dispatch", args).contains("name"));
}
