use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use wells_protocol::AgentState;

use super::manifest::{Drafts, session_label};
use crate::state::AppState;

pub const SYSTEM_OPENER: &str = "/usr/bin/open";
const WAIT_THEN_OPEN: &str = "i=0; while kill -0 \"$1\" 2>/dev/null; do i=$((i+1)); \
     if [ \"$i\" -ge 600 ]; then exit 1; fi; sleep 0.1; done; exec \"$2\" \"$3\"";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestartCheck {
    pub blocked: Vec<String>,
    pub unsent: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartDecision {
    RestartNow,
    Confirm(Vec<String>),
}

impl RestartCheck {
    #[must_use]
    pub fn new(state: &AppState, drafts: &Drafts) -> Self {
        Self {
            blocked: state
                .sessions
                .iter()
                .filter(|s| !s.process.is_exited() && s.status.state == AgentState::Blocked)
                .map(session_label)
                .collect(),
            unsent: drafts.unsent(),
        }
    }
}

#[must_use]
pub fn decide_restart(check: &RestartCheck) -> RestartDecision {
    let reasons: Vec<String> = check
        .blocked
        .iter()
        .map(|name| format!("{name} is waiting for you"))
        .chain(
            check
                .unsent
                .iter()
                .map(|what| format!("{what} has unsent changes")),
        )
        .collect();
    if reasons.is_empty() {
        RestartDecision::RestartNow
    } else {
        RestartDecision::Confirm(reasons)
    }
}

pub trait Relauncher {
    fn schedule(&self, app: &Path, pid: u32) -> Result<(), String>;
    fn quit(&self, cx: &mut gpui::App);
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRelauncher;

impl Relauncher for SystemRelauncher {
    fn schedule(&self, app: &Path, pid: u32) -> Result<(), String> {
        relaunch_command(Path::new(SYSTEM_OPENER), app, pid)
            .spawn()
            .map(drop)
            .map_err(|err| format!("cannot start the relauncher: {err}"))
    }

    fn quit(&self, cx: &mut gpui::App) {
        cx.quit();
    }
}

#[must_use]
pub fn relaunch_command(opener: &Path, app: &Path, pid: u32) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(WAIT_THEN_OPEN)
        .arg("wells-relaunch")
        .arg(pid.to_string())
        .arg(opener)
        .arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

#[must_use]
pub fn relaunch_target(app: &Path, exe: Option<&Path>) -> Option<std::path::PathBuf> {
    let exe = exe?;
    let app_name = app.file_name()?;
    exe.ancestors()
        .find(|dir| dir.file_name() == Some(app_name))
        .filter(|dir| dir.extension().is_some_and(|ext| ext == "app"))
        .filter(|dir| *dir == app || same_file(dir, app))
        .map(|_| app.to_path_buf())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
