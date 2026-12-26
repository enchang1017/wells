//! Wire protocol, DTOs, JSON-RPC 2.0 NDJSON framing, and OpenRPC 1.3.2 schema for `wells`.
#![recursion_limit = "256"]

pub mod collab;
pub mod desktop;
pub mod error;
pub mod events;
pub mod jsonrpc;
pub mod layout;
pub mod message;
pub mod methods;
pub mod schema;
pub mod types;

/// Protocol version announced by `wells-core` and checked by `wells-cli`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

pub use error::{JsonRpcError, ProtocolError, error_code};
pub use events::DaemonEvent;
pub use jsonrpc::{
    JSONRPC_VERSION, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    RequestId, decode_ndjson, decode_ndjson_line, encode_ndjson_line,
};
pub use layout::{
    DEFAULT_LAYOUT_WATCH_TIMEOUT_MS, LayoutConflictData, LayoutGetParams, LayoutGetResult,
    LayoutUpdateParams, LayoutUpdateResult, LayoutWatchParams, LayoutWatchResult,
    MAX_LAYOUT_WATCH_TIMEOUT_MS,
};
pub use message::MessageEnvelope;
pub use methods::{
    ALL_METHODS, ALL_NOTIFICATIONS, EventsNotification, EventsSubscribeParams,
    EventsSubscribeResult, METHOD_SESSION_DELIVER, METHOD_SESSION_DELIVER_CANCEL,
    METHOD_SESSION_LABEL, METHOD_SESSION_PARENT_NOTIFY, METHOD_SESSION_PRESERVE,
    METHOD_SESSION_QUICK_REPLY, METHOD_SESSION_RECOVER, METHOD_SESSION_SUPERVISE,
    METHOD_SESSION_SUPERVISE_CANCEL, METHOD_SESSION_UPDATE_META, ServerPingParams,
    ServerPingResult, ServerShutdownParams, ServerShutdownResult, ServerStatusParams,
    ServerStatusResult, SessionAdoptParams, SessionAdoptResult, SessionAttachParams,
    SessionAttachResult, SessionDeliverCancelParams, SessionDeliverCancelResult,
    SessionDeliverParams, SessionDeliverResult, SessionGetParams, SessionGetResult,
    SessionInputNotification, SessionKillParams, SessionKillResult, SessionLabelParams,
    SessionLabelResult, SessionListParams, SessionListResult, SessionOutputNotification,
    SessionParentNotifyParams, SessionParentNotifyResult, SessionPreserveParams,
    SessionPreserveResult, SessionQuickReplyParams, SessionQuickReplyResult, SessionReadParams,
    SessionReadResult, SessionRecoverParams, SessionRecoverResult, SessionRemoveParams,
    SessionRemoveResult, SessionReportParams, SessionReportResult, SessionResizeParams,
    SessionResizeResult, SessionSendParams, SessionSendResult, SessionSnapshotNotification,
    SessionSpawnParams, SessionSpawnResult, SessionSuperviseCancelParams,
    SessionSuperviseCancelResult, SessionSuperviseParams, SessionSuperviseResult,
    SessionUpdateMetaParams, SessionUpdateMetaResult, SessionWaitParams, SessionWaitResult, method,
    notification,
};
pub use schema::{OPENRPC_VERSION, openrpc_schema};
pub use types::{
    AgentKind, AgentState, AgentStatus, AttentionInfo, ChildInterruptResult, ChildJobStatus,
    DEFAULT_COLS, DEFAULT_ROWS, DeliveryStatus, InterruptAction, InterruptReport, OutputCondition,
    OutputMatchResult, ParseAgentKindError, ParseAgentStateError, ParseSuperviseModeError,
    ParseTeamRoleError, ParseWaitConditionError, ProcessState, RecoveredSessionInfo,
    RecoverySkipReason, RecoverySource, SessionId, SessionInfo, SessionMeta, SkippedRecoveryInfo,
    SuperviseMode, SuperviseProgressReport, SuperviseStatus, TeamRole, TerminalSize, WaitCondition,
};
