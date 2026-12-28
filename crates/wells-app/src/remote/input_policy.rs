//! What happens to commands and keystrokes while a daemon link is down (ADR-0033).
//!
//! Input is never queued: anything typed or sent while disconnected is dropped and the user
//! is told, so a reconnect can never replay stale keystrokes into a running agent.

use crate::backend::BackendCommand;

use super::link::LinkStatus;
use super::scope::MachineScope;

/// Which daemon a backend worker talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Local,
    Remote,
}

/// Handling of a command received while the backend is offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineAction {
    TrackPane,
    Queue,
    DropInput,
    FailSpawn,
    Ignore,
}

pub fn offline_action(cmd: &BackendCommand, kind: LinkKind) -> OfflineAction {
    match cmd {
        BackendCommand::AttachPane { .. }
        | BackendCommand::DetachPane { .. }
        | BackendCommand::Resize { .. } => OfflineAction::TrackPane,
        BackendCommand::SendText { .. }
        | BackendCommand::QuickReply { .. }
        | BackendCommand::SendRawInput { .. } => OfflineAction::DropInput,
        BackendCommand::LaunchIntoPane { .. } | BackendCommand::ResumeIntoPane { .. } => {
            OfflineAction::FailSpawn
        }
        BackendCommand::SpawnIntoPane { .. } if kind == LinkKind::Remote => {
            OfflineAction::FailSpawn
        }
        BackendCommand::Spawn { .. }
        | BackendCommand::SpawnIntoPane { .. }
        | BackendCommand::Kill { .. }
        | BackendCommand::Remove { .. }
        | BackendCommand::Refresh
        | BackendCommand::PromoteLead { .. }
        | BackendCommand::AdoptSession { .. }
        | BackendCommand::ReviveSession { .. }
        | BackendCommand::ReviveTeam { .. } => OfflineAction::Queue,
        BackendCommand::RefreshHistory
        | BackendCommand::RefreshInspector { .. }
        | BackendCommand::ArchiveTeam { .. }
        | BackendCommand::InspectLaunchFolder { .. }
        | BackendCommand::ReadOutput { .. }
        | BackendCommand::DaemonRestart(_)
        | BackendCommand::Shutdown => OfflineAction::Ignore,
    }
}

/// Whether a command whose RPC broke mid-flight may run again after reconnecting.
///
/// Input may already have reached the PTY, so it is never retried. A remote spawn may
/// already have started a session on the remote daemon, so it is not retried either.
pub fn may_replay_after_disconnect(cmd: &BackendCommand, kind: LinkKind) -> bool {
    match cmd {
        BackendCommand::SendText { .. }
        | BackendCommand::QuickReply { .. }
        | BackendCommand::SendRawInput { .. }
        | BackendCommand::ResumeIntoPane { .. } => false,
        BackendCommand::Spawn { .. } | BackendCommand::SpawnIntoPane { .. } => {
            kind == LinkKind::Local
        }
        _ => true,
    }
}

pub fn dropped_input_message(scope: &MachineScope) -> String {
    match scope {
        MachineScope::Local => "Input not sent: the wells daemon is disconnected. Typing is never \
                                replayed after reconnect."
            .to_owned(),
        MachineScope::Remote(alias) => format!(
            "Input not sent: {alias} is disconnected. Typing is never replayed after reconnect; \
             the remote session keeps running."
        ),
    }
}

pub fn offline_spawn_message(scope: &MachineScope) -> String {
    match scope {
        MachineScope::Local => "Wells is offline. Try again when the daemon connects.".to_owned(),
        MachineScope::Remote(alias) => {
            format!("{alias} is disconnected. Try again when the machine reconnects.")
        }
    }
}

/// Decision for a keystroke aimed at a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputDecision {
    Send,
    Drop(String),
}

/// Decides whether input for a pane may be written now.
///
/// `link` is the pane's machine link status, `pane_live` whether the pane's stream is attached.
pub fn pane_input_decision(
    scope: &MachineScope,
    link_connected: bool,
    pane_live: bool,
) -> InputDecision {
    if !link_connected {
        return InputDecision::Drop(dropped_input_message(scope));
    }
    if !pane_live {
        return InputDecision::Drop(
            "Input not sent: the terminal is reattaching. Type again once it shows LIVE."
                .to_owned(),
        );
    }
    InputDecision::Send
}

pub fn link_connected(status: Option<&LinkStatus>) -> bool {
    status.is_some_and(LinkStatus::is_connected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::PaneId;

    fn raw() -> BackendCommand {
        BackendCommand::SendRawInput {
            pane_id: PaneId(1),
            bytes: b"ls\r".to_vec(),
        }
    }

    fn send_text() -> BackendCommand {
        BackendCommand::SendText {
            target: "w".to_owned(),
            text: "hi".to_owned(),
        }
    }

    fn spawn_into_pane() -> BackendCommand {
        BackendCommand::SpawnIntoPane {
            pane_id: PaneId(2),
            name: None,
            command: Vec::new(),
            cwd: None,
            cols: 80,
            rows: 24,
        }
    }

    #[test]
    fn input_is_dropped_offline_on_every_link_kind() {
        for kind in [LinkKind::Local, LinkKind::Remote] {
            assert_eq!(offline_action(&raw(), kind), OfflineAction::DropInput);
            assert_eq!(offline_action(&send_text(), kind), OfflineAction::DropInput);
            let quick = BackendCommand::QuickReply {
                target: "w".to_owned(),
                text: "y".to_owned(),
                no_enter: false,
            };
            assert_eq!(offline_action(&quick, kind), OfflineAction::DropInput);
        }
    }

    #[test]
    fn remote_spawn_fails_fast_while_local_spawn_waits() {
        assert_eq!(
            offline_action(&spawn_into_pane(), LinkKind::Local),
            OfflineAction::Queue
        );
        assert_eq!(
            offline_action(&spawn_into_pane(), LinkKind::Remote),
            OfflineAction::FailSpawn
        );
    }

    #[test]
    fn pane_bookkeeping_and_kill_survive_offline() {
        let attach = BackendCommand::AttachPane {
            pane_id: PaneId(1),
            target: "abc".to_owned(),
        };
        assert_eq!(
            offline_action(&attach, LinkKind::Remote),
            OfflineAction::TrackPane
        );
        let kill = BackendCommand::Kill {
            target: "abc".to_owned(),
        };
        assert_eq!(
            offline_action(&kill, LinkKind::Remote),
            OfflineAction::Queue
        );
        assert_eq!(
            offline_action(&BackendCommand::RefreshHistory, LinkKind::Local),
            OfflineAction::Ignore
        );
    }

    #[test]
    fn broken_input_rpc_is_never_replayed() {
        for kind in [LinkKind::Local, LinkKind::Remote] {
            assert!(!may_replay_after_disconnect(&send_text(), kind));
            assert!(!may_replay_after_disconnect(&raw(), kind));
        }
        assert!(may_replay_after_disconnect(
            &spawn_into_pane(),
            LinkKind::Local
        ));
        assert!(!may_replay_after_disconnect(
            &spawn_into_pane(),
            LinkKind::Remote
        ));
        let kill = BackendCommand::Kill {
            target: "abc".to_owned(),
        };
        assert!(may_replay_after_disconnect(&kill, LinkKind::Remote));
    }

    #[test]
    fn pane_input_requires_connected_link_and_live_stream() {
        let gpu = MachineScope::remote("gpu");
        assert_eq!(pane_input_decision(&gpu, true, true), InputDecision::Send);
        match pane_input_decision(&gpu, false, true) {
            InputDecision::Drop(msg) => {
                assert!(msg.contains("gpu is disconnected"));
                assert!(msg.contains("never replayed"));
            }
            InputDecision::Send => panic!("disconnected input must drop"),
        }
        match pane_input_decision(&MachineScope::Local, true, false) {
            InputDecision::Drop(msg) => assert!(msg.contains("reattaching")),
            InputDecision::Send => panic!("detached input must drop"),
        }
        assert!(!link_connected(None));
        assert!(link_connected(Some(&LinkStatus::Connected)));
    }
}
