use clap::Parser;

use super::prepare::provided_inputs;
use super::{Request, WorkflowCommand};
use crate::{Cli, Commands};

fn request(input: &[&str], task: Option<&str>) -> Request {
    Request {
        name: "x".to_owned(),
        input: input.iter().map(|s| (*s).to_owned()).collect(),
        task: task.map(str::to_owned),
        cwd: None,
        json: false,
    }
}

#[test]
fn task_flag_is_shorthand_for_the_task_input() {
    let inputs = provided_inputs(&request(&["reviewer=codex"], Some("Do it"))).expect("ok");
    assert_eq!(inputs["task"], "Do it");
    assert_eq!(inputs["reviewer"], "codex");
    let err = provided_inputs(&request(&["task=a"], Some("b"))).expect_err("twice");
    assert_eq!(err.exit_code(), 2);
    let err = provided_inputs(&request(&["oops"], None)).expect_err("bad");
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn workflow_subcommands_parse() {
    let cli = Cli::try_parse_from([
        "wells",
        "workflow",
        "run",
        "wells-write-review",
        "--task",
        "Add retry",
        "--input",
        "reviewer=codex",
        "--dry-run",
        "--json",
    ])
    .expect("run");
    let Some(Commands::Workflow {
        action:
            WorkflowCommand::Run {
                name,
                input,
                dry_run,
                json,
                ..
            },
    }) = cli.command
    else {
        panic!("not a workflow run");
    };
    assert_eq!(name, "wells-write-review");
    assert_eq!(input, vec!["reviewer=codex"]);
    assert!(dry_run && json);
    assert!(Cli::try_parse_from(["wells", "workflow", "ls", "--json"]).is_ok());
    assert!(
        Cli::try_parse_from([
            "wells",
            "workflow",
            "show",
            "wells-parallel",
            "--input",
            "workers=2"
        ])
        .is_ok()
    );
    assert!(Cli::try_parse_from(["wells", "workflow", "run"]).is_err());
}
