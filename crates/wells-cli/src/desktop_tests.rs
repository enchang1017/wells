use clap::Parser;

use super::*;

#[derive(Debug, Parser)]
struct TestCli {
    #[command(subcommand)]
    command: DesktopCommand,
}

fn parse(args: &[&str]) -> DesktopCommand {
    let mut argv = vec!["desktop"];
    argv.extend_from_slice(args);
    TestCli::try_parse_from(argv).expect("parse").command
}

fn procs(spec: &[(u32, &[(u64, bool)])]) -> Vec<ProcessWindows> {
    spec.iter()
        .map(|(pid, windows)| ProcessWindows {
            pid: *pid,
            windows: windows.to_vec(),
        })
        .collect()
}

#[test]
fn window_selector_accepts_id_and_pid_pairs() {
    assert_eq!(
        parse_window_selector("7"),
        Ok(WindowSelector {
            pid: None,
            window: 7
        })
    );
    assert_eq!(
        parse_window_selector(" 123:4 "),
        Ok(WindowSelector {
            pid: Some(123),
            window: 4
        })
    );
    for bad in ["", "x", "0:1", "1:", ":1", "1:2:3", "-1"] {
        assert!(parse_window_selector(bad).is_err(), "{bad}");
    }
}

#[test]
fn param_pairs_require_key_value_and_reject_duplicates() {
    let parsed = parse_param_pairs(&["name=api".to_owned(), "title=a=b".to_owned()]).expect("ok");
    assert_eq!(parsed.get("name").map(String::as_str), Some("api"));
    assert_eq!(parsed.get("title").map(String::as_str), Some("a=b"));
    assert!(
        parse_param_pairs(&["name".to_owned()])
            .unwrap_err()
            .contains("KEY=VALUE")
    );
    assert!(
        parse_param_pairs(&["=x".to_owned()])
            .unwrap_err()
            .contains("empty key")
    );
    assert!(
        parse_param_pairs(&["a=1".to_owned(), "a=2".to_owned()])
            .unwrap_err()
            .contains("duplicate")
    );
}

#[test]
fn choose_process_prefers_explicit_then_focused_then_first() {
    let single = procs(&[(10, &[])]);
    assert_eq!(choose_process(&single, None).expect("single").0, 0);
    let selector = WindowSelector {
        pid: None,
        window: 3,
    };
    assert_eq!(
        choose_process(&single, Some(selector)).expect("single id"),
        (0, Some(3))
    );

    let multi = procs(&[(10, &[(1, false)]), (20, &[(1, false), (2, true)])]);
    assert_eq!(choose_process(&multi, None).expect("focused"), (1, None));
    let only_first = procs(&[(10, &[]), (20, &[(5, false)])]);
    assert_eq!(
        choose_process(&only_first, None)
            .expect("first with window")
            .0,
        1
    );
    assert_eq!(
        choose_process(
            &multi,
            Some(WindowSelector {
                pid: None,
                window: 2
            })
        )
        .expect("unique"),
        (1, Some(2))
    );
    let pinned = WindowSelector {
        pid: Some(10),
        window: 1,
    };
    assert_eq!(
        choose_process(&multi, Some(pinned)).expect("pid"),
        (0, Some(1))
    );
}

#[test]
fn choose_process_reports_ambiguous_and_missing_targets() {
    let multi = procs(&[(10, &[(1, false)]), (20, &[(1, true)])]);
    let err = choose_process(
        &multi,
        Some(WindowSelector {
            pid: None,
            window: 1,
        }),
    )
    .unwrap_err();
    assert!(err.message().contains("PID:1"), "{}", err.message());
    let err = choose_process(
        &multi,
        Some(WindowSelector {
            pid: None,
            window: 9,
        }),
    )
    .unwrap_err();
    assert!(
        err.message().contains("no open window"),
        "{}",
        err.message()
    );
    let err = choose_process(
        &multi,
        Some(WindowSelector {
            pid: Some(99),
            window: 1,
        }),
    )
    .unwrap_err();
    assert!(err.message().contains("pid 99"), "{}", err.message());
}

#[test]
fn error_categories_map_to_distinct_exit_codes() {
    let code = |err: DesktopCliError| format!("{:?}", err.exit_code());
    assert_eq!(
        code(DesktopCliError::NotRunning(String::new())),
        format!("{:?}", ExitCode::from(EXIT_NOT_RUNNING))
    );
    assert_eq!(
        code(DesktopCliError::NoWindow(String::new())),
        format!("{:?}", ExitCode::from(EXIT_NO_WINDOW))
    );
    assert_eq!(
        code(DesktopCliError::Remote(JsonRpcError::new(
            desktop_error_code::NO_WINDOW,
            "x"
        ))),
        format!("{:?}", ExitCode::from(EXIT_NO_WINDOW))
    );
    assert_eq!(
        code(DesktopCliError::Remote(JsonRpcError::new(
            desktop_error_code::UNKNOWN_ACTION,
            "x"
        ))),
        format!("{:?}", ExitCode::FAILURE)
    );
}

#[test]
fn clap_parses_every_desktop_subcommand() {
    assert!(matches!(
        parse(&["windows", "--json"]),
        DesktopCommand::Windows { json: true }
    ));
    let DesktopCommand::State { target } = parse(&["state", "--window", "1:2"]) else {
        panic!("state");
    };
    assert_eq!(target.window.as_deref(), Some("1:2"));
    assert!(matches!(
        parse(&["actions", "--available", "--json"]),
        DesktopCommand::Actions {
            available: true,
            ..
        }
    ));
    let DesktopCommand::Run {
        action_id, params, ..
    } = parse(&["run", "space.new", "--param", "name=api", "-p", "x=y"])
    else {
        panic!("run");
    };
    assert_eq!(action_id, "space.new");
    assert_eq!(params, vec!["name=api".to_owned(), "x=y".to_owned()]);
    let DesktopCommand::Screenshot { path, redact, .. } =
        parse(&["screenshot", "/tmp/a.png", "--redact"])
    else {
        panic!("screenshot");
    };
    assert_eq!((path, redact), (PathBuf::from("/tmp/a.png"), true));
    assert!(matches!(
        parse(&["diagnose"]),
        DesktopCommand::Diagnose { .. }
    ));
    assert!(TestCli::try_parse_from(["desktop", "run"]).is_err());
    assert!(TestCli::try_parse_from(["desktop", "screenshot"]).is_err());
}
