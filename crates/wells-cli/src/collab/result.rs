use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgMatches, Args, Command, FromArgMatches, Subcommand, ValueEnum};
use wells_protocol::SessionId;
use wells_protocol::collab::{
    CollabResultSubmitParams, ResultStatus, TaskResult, TestEvidence, TestStatus, collab_method,
};

use super::client::{absolute, call, finish, run_with_daemon};
use super::output::{single_line, wire_name, write_json, write_line};
use super::send::worker_session;

const TEST: &str = "test";
const TEST_STATUS: &str = "test-status";
const TEST_LOG: &str = "test-log";

#[derive(Debug, Subcommand)]
pub enum ResultCommand {
    /// Submit a structured, self-reported result for the task this session works on.
    Submit(SubmitArgs),
}

#[derive(Debug, Args)]
pub struct SubmitArgs {
    /// Outcome of the task.
    #[arg(long, value_enum, default_value = "done")]
    status: StatusArg,
    /// Summary of the work, up to 4000 characters.
    #[arg(long, value_name = "TEXT")]
    summary: String,
    /// Branch holding the work.
    #[arg(long, value_name = "BRANCH", allow_hyphen_values = true)]
    branch: Option<String>,
    /// Commit holding the work, 7 to 40 hexadecimal digits.
    #[arg(long, value_name = "SHA")]
    commit: Option<String>,
    #[command(flatten)]
    tests: TestArgs,
    /// File produced inside the task directory (repeatable).
    #[arg(long = "artifact", value_name = "PATH")]
    artifacts: Vec<PathBuf>,
    /// What prevents completion (repeatable).
    #[arg(long = "blocker", value_name = "TEXT")]
    blockers: Vec<String>,
    /// Output machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum StatusArg {
    Done,
    Blocked,
    Failed,
}

impl From<StatusArg> for ResultStatus {
    fn from(status: StatusArg) -> Self {
        match status {
            StatusArg::Done => Self::Done,
            StatusArg::Blocked => Self::Blocked,
            StatusArg::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestArgs {
    runs: Vec<TestEvidence>,
}

impl Args for TestArgs {
    fn augment_args(cmd: Command) -> Command {
        let repeated = |name: &'static str| Arg::new(name).long(name).action(ArgAction::Append);
        cmd.arg(
            repeated(TEST)
                .value_name("COMMAND")
                .help("Test command that was run (repeatable); follow it with --test-status"),
        )
        .arg(
            repeated(TEST_STATUS)
                .value_name("STATUS")
                .value_parser(["pass", "fail"])
                .help("Outcome of the preceding --test"),
        )
        .arg(
            repeated(TEST_LOG)
                .value_name("PATH")
                .help("Log file of the preceding --test, inside the task directory"),
        )
    }

    fn augment_args_for_update(cmd: Command) -> Command {
        Self::augment_args(cmd)
    }
}

impl FromArgMatches for TestArgs {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, clap::Error> {
        group_tests(
            &positioned(matches, TEST),
            &positioned(matches, TEST_STATUS),
            &positioned(matches, TEST_LOG),
        )
        .map(|runs| Self { runs })
        .map_err(|message| {
            clap::Error::raw(
                clap::error::ErrorKind::ValueValidation,
                format!("{message}\n"),
            )
        })
    }

    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), clap::Error> {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
}

type Positioned = Vec<(usize, String)>;

fn positioned(matches: &ArgMatches, name: &str) -> Positioned {
    let values = matches.get_many::<String>(name).into_iter().flatten();
    let indices = matches.indices_of(name).into_iter().flatten();
    indices.zip(values.cloned()).collect()
}

fn values_between(values: &Positioned, start: usize, end: usize) -> Vec<&String> {
    values
        .iter()
        .filter(|(index, _)| *index > start && *index < end)
        .map(|(_, value)| value)
        .collect()
}

fn group_tests(
    tests: &Positioned,
    statuses: &Positioned,
    logs: &Positioned,
) -> Result<Vec<TestEvidence>, String> {
    let first = tests.first().map_or(usize::MAX, |(index, _)| *index);
    if statuses.iter().chain(logs).any(|(index, _)| *index < first) {
        return Err("--test-status and --test-log must follow a --test".to_owned());
    }
    let ends = tests
        .iter()
        .skip(1)
        .map(|(index, _)| *index)
        .chain([usize::MAX]);
    tests
        .iter()
        .zip(ends)
        .map(|((start, command), end)| {
            let status = values_between(statuses, *start, end);
            let log = values_between(logs, *start, end);
            let ([status], true) = (status.as_slice(), log.len() <= 1) else {
                return Err(format!(
                    "--test {command:?} needs exactly one --test-status and at most one --test-log"
                ));
            };
            Ok(TestEvidence {
                command: command.clone(),
                status: if status.as_str() == "pass" {
                    TestStatus::Pass
                } else {
                    TestStatus::Fail
                },
                log_path: log.first().map(|path| (*path).clone()),
            })
        })
        .collect()
}

pub fn submit_params(
    args: &SubmitArgs,
    session_id: SessionId,
) -> Result<CollabResultSubmitParams, String> {
    let tests = args
        .tests
        .runs
        .iter()
        .map(|run| {
            let log_path = run
                .log_path
                .as_deref()
                .map(|path| absolute(Path::new(path)))
                .transpose()?;
            Ok(TestEvidence {
                log_path,
                ..run.clone()
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let artifacts = args
        .artifacts
        .iter()
        .map(|path| absolute(path))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CollabResultSubmitParams {
        session_id,
        status: args.status.into(),
        summary: args.summary.clone(),
        branch: args.branch.clone(),
        commit: args.commit.clone(),
        tests,
        artifacts,
        blockers: args.blockers.clone(),
    })
}

pub fn run_result(socket: Option<PathBuf>, autostart: bool, action: ResultCommand) -> ExitCode {
    let ResultCommand::Submit(args) = action;
    let params = match worker_session().and_then(|id| submit_params(&args, id)) {
        Ok(params) => params,
        Err(err) => return finish("result", Err(err)),
    };
    run_with_daemon(socket, autostart, "result", move |paths| async move {
        let result: TaskResult = call(&paths, collab_method::RESULT_SUBMIT, &params).await?;
        if args.json {
            write_json(&result)?;
        } else {
            write_line(&format!(
                "{}  {}  {}",
                result.task_id,
                wire_name(&result.status),
                single_line(&result.summary)
            ))?;
        }
        Ok(ExitCode::SUCCESS)
    })
}
