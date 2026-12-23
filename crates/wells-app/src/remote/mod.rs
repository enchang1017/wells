//! Remote Spaces: machine-scoped sessions, link status and reattach policy (ADR-0033).

pub mod hub;
pub mod input_policy;
pub mod link;
pub mod scope;
pub mod sessions;
pub mod starter;
mod state_ext;
pub mod tunnel;

pub use hub::{RemoteHub, next_status};
pub use input_policy::{
    InputDecision, LinkKind, OfflineAction, dropped_input_message, link_connected,
    may_replay_after_disconnect, offline_action, offline_spawn_message, pane_input_decision,
};
pub use link::{LinkStatus, RetryDelay};
pub use scope::{MachineScope, ScopedTarget, SessionKey, pane_event_accepted, parse_scoped_target};
pub use sessions::RemoteSessions;
pub use tunnel::{RemoteLinkConfig, check_remote_protocol, load_machine, prepare_remote_link};
