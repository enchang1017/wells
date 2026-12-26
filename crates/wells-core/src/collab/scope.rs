use std::collections::HashSet;

use wells_protocol::collab::{StatusEventState, TaskState};
use wells_protocol::{AgentState, ProcessState, SessionInfo};

pub fn task_state(session: Option<&SessionInfo>, last: Option<StatusEventState>) -> TaskState {
    let Some(session) = session else {
        return TaskState::Exited;
    };
    match (&session.process, session.status.state) {
        (ProcessState::Exited { .. }, _) => TaskState::Exited,
        (ProcessState::Starting, _) => TaskState::Starting,
        (_, AgentState::Working) => TaskState::Working,
        (_, AgentState::Blocked) => TaskState::NeedsYou,
        (_, AgentState::Done) => TaskState::Done,
        (_, AgentState::Error) => TaskState::Error,
        (_, AgentState::Idle) => idle_task_state(session, last),
    }
}

fn idle_task_state(session: &SessionInfo, last: Option<StatusEventState>) -> TaskState {
    match last {
        Some(StatusEventState::Done) => TaskState::Done,
        Some(StatusEventState::Error) => TaskState::Error,
        _ if session.status.app.is_none() => TaskState::Starting,
        _ => TaskState::Working,
    }
}

pub fn owning_task<'a>(
    session_id: &'a str,
    parent_of: impl Fn(&str) -> Option<&'a str>,
    task_of: impl Fn(&str) -> Option<&'a str>,
) -> Option<&'a str> {
    let mut visited = HashSet::new();
    let mut current = session_id;
    while visited.insert(current) {
        if let Some(task_id) = task_of(current) {
            return Some(task_id);
        }
        current = parent_of(current)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(id: &'static str) -> Option<&'static str> {
        owning_task(
            id,
            |id| match id {
                "child" => Some("worker"),
                "grandchild" => Some("child"),
                "worker" => Some("lead"),
                "loop-a" => Some("loop-b"),
                "loop-b" => Some("loop-a"),
                "orphan" => Some("removed"),
                _ => None,
            },
            |id| match id {
                "worker" => Some("task-1"),
                _ => None,
            },
        )
    }

    #[test]
    fn tasks_cover_their_session_and_descendants() {
        for id in ["worker", "child", "grandchild"] {
            assert_eq!(resolve(id), Some("task-1"), "{id}");
        }
    }

    #[test]
    fn ancestors_strangers_and_cycles_are_not_owned() {
        for id in ["lead", "stranger", "orphan", "loop-a"] {
            assert_eq!(resolve(id), None, "{id}");
        }
    }
}
