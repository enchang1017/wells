//! Machine-readable OpenRPC 1.3.2 schema builder for `wells`.

use serde_json::{Value, json};

use crate::PROTOCOL_VERSION;
use crate::error::error_code;
use crate::methods::{method, notification};

/// OpenRPC specification version emitted by [`openrpc_schema`].
pub const OPENRPC_VERSION: &str = "1.3.2";

fn param(name: &str, required: bool, description: &str, schema: Value) -> Value {
    json!({
        "name": name,
        "required": required,
        "description": description,
        "schema": schema,
    })
}

fn error_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/errors/{name}") })
}

struct MethodSpec<'a> {
    name: &'a str,
    summary: &'a str,
    description: &'a str,
    params: Value,
    result_name: &'a str,
    result_desc: &'a str,
    result_schema: Value,
    errors: Value,
}

fn rpc_method(spec: MethodSpec<'_>) -> Value {
    json!({
        "name": spec.name,
        "summary": spec.summary,
        "description": spec.description,
        "paramStructure": "by-name",
        "params": spec.params,
        "result": {
            "name": spec.result_name,
            "description": spec.result_desc,
            "schema": spec.result_schema,
        },
        "errors": spec.errors,
    })
}

/// Builds the complete OpenRPC 1.3.2 schema document describing all 41 `wells` RPC methods,
/// domain types, error codes, and streaming notifications.
pub fn openrpc_schema() -> Value {
    let mut doc = base_schema();
    if let Some(methods) = doc["methods"].as_array_mut() {
        methods.extend(crate::layout::layout_method_schemas());
        methods.extend(crate::collab::schema::collab_method_schemas());
    }
    if let Some(errors) = doc["components"]["errors"].as_object_mut() {
        errors.insert(
            "LayoutConflict".to_owned(),
            crate::layout::layout_conflict_error_schema(),
        );
        errors.extend(crate::collab::schema::collab_error_schemas());
    }
    if let Some(notifications) = doc["x-notifications"].as_array_mut() {
        notifications.push(crate::collab::schema::collab_notification_schema());
    }
    doc
}

fn base_schema() -> Value {
    json!({
        "openrpc": OPENRPC_VERSION,
        "info": {
            "title": "wells JSON-RPC 2.0 API",
            "version": PROTOCOL_VERSION,
            "description": "Unix Domain Socket NDJSON JSON-RPC 2.0 control plane for persistent macOS PTY sessions and AI coding agents.",
            "license": {
                "name": "MIT"
            }
        },
        "methods": [
            rpc_method(MethodSpec {
                name: method::SERVER_PING,
                summary: "Check daemon liveness",
                description: "Verifies the background daemon is responsive and returns protocol and server version info.",
                params: json!([]),
                result_name: "pingResult",
                result_desc: "Daemon liveness and version response.",
                result_schema: json!({
                    "type": "object",
                    "required": ["pong", "protocol_version", "server_version", "timestamp_ms"],
                    "properties": {
                        "pong": { "type": "boolean" },
                        "protocol_version": { "type": "string" },
                        "server_version": { "type": "string" },
                        "timestamp_ms": { "type": "integer", "minimum": 0 }
                    }
                }),
                errors: json!([error_ref("InternalError")]),
            }),
            rpc_method(MethodSpec {
                name: method::SERVER_STATUS,
                summary: "Inspect daemon runtime status",
                description: "Returns protocol and binary versions, daemon PID, uptime, active socket path, and session counts.",
                params: json!([]),
                result_name: "statusResult",
                result_desc: "Daemon status summary.",
                result_schema: json!({
                    "type": "object",
                    "required": [
                        "protocol_version",
                        "server_version",
                        "binary_version",
                        "pid",
                        "uptime_ms",
                        "session_count",
                        "running_session_count",
                        "socket_path"
                    ],
                    "properties": {
                        "protocol_version": { "type": "string" },
                        "server_version": { "type": "string" },
                        "binary_version": { "type": "string" },
                        "pid": { "type": "integer", "minimum": 0 },
                        "uptime_ms": { "type": "integer", "minimum": 0 },
                        "session_count": { "type": "integer", "minimum": 0 },
                        "running_session_count": { "type": "integer", "minimum": 0 },
                        "socket_path": { "type": "string" }
                    }
                }),
                errors: json!([error_ref("InternalError")]),
            }),
            rpc_method(MethodSpec {
                name: method::SERVER_SHUTDOWN,
                summary: "Shut down the daemon",
                description: "Initiates graceful daemon shutdown and socket cleanup.",
                params: json!([
                    param("force", false, "Forcefully terminate running sessions immediately.", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "shutdownResult",
                result_desc: "Shutdown acknowledgement.",
                result_schema: json!({
                    "type": "object",
                    "required": ["shutting_down"],
                    "properties": {
                        "shutting_down": { "type": "boolean" }
                    }
                }),
                errors: json!([error_ref("InternalError")]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_SPAWN,
                summary: "Spawn a persistent PTY session",
                description: "Creates a new managed macOS PTY session with optional name, command, working directory, environment, and viewport dimensions.",
                params: json!([
                    param("name", false, "Optional human-readable unique session name.", json!({ "type": "string" })),
                    param("command", false, "Command and arguments to execute; empty defaults to $SHELL.", json!({ "type": "array", "items": { "type": "string" } })),
                    param("cwd", false, "Working directory for the child process.", json!({ "type": "string" })),
                    param("env", false, "Additional environment variables injected into the child process.", json!({ "type": "object", "additionalProperties": { "type": "string" } })),
                    param("cols", false, "Initial terminal width in columns (default 120).", json!({ "type": "integer", "minimum": 1 })),
                    param("rows", false, "Initial terminal height in rows (default 36).", json!({ "type": "integer", "minimum": 1 })),
                    param("agent_kind", false, "Optional coding-agent kind (auto-detected from command when omitted).", json!({ "$ref": "#/components/schemas/AgentKind" })),
                    param("team_id", false, "Optional team identifier grouping collaborating sessions.", json!({ "type": "string" })),
                    param("team_name", false, "Optional human-readable team name.", json!({ "type": "string" })),
                    param("role", false, "Optional team collaboration role (solo, lead, worker).", json!({ "$ref": "#/components/schemas/TeamRole" })),
                    param("parent_session_id", false, "Optional parent session ID.", json!({ "$ref": "#/components/schemas/SessionId" })),
                    param("agent_session_hash", false, "Optional vendor-native session/conversation ID.", json!({ "type": "string" })),
                    param("task_summary", false, "Optional short summary of the session's current task.", json!({ "type": "string" })),
                    param("worktree_path", false, "Optional git worktree path associated with this session.", json!({ "type": "string" })),
                    param("labels", false, "Optional key=value labels attached to the session.", json!({ "type": "object", "additionalProperties": { "type": "string" } }))
                ]),
                result_name: "spawnResult",
                result_desc: "Metadata of the newly spawned session.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session"],
                    "properties": {
                        "session": { "$ref": "#/components/schemas/SessionInfo" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("DuplicateSessionName"),
                    error_ref("InternalError")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_LIST,
                summary: "List managed sessions",
                description: "Returns metadata for all sessions in the daemon registry.",
                params: json!([
                    param("include_exited", false, "Include exited sessions retained in the registry (default true).", json!({ "type": "boolean", "default": true }))
                ]),
                result_name: "listResult",
                result_desc: "List of session metadata records.",
                result_schema: json!({
                    "type": "object",
                    "required": ["sessions"],
                    "properties": {
                        "sessions": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/SessionInfo" }
                        }
                    }
                }),
                errors: json!([error_ref("InternalError")]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_GET,
                summary: "Get session metadata",
                description: "Looks up a single session by exact name, exact ID, or unique ID prefix.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" }))
                ]),
                result_name: "getResult",
                result_desc: "Resolved session metadata.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session"],
                    "properties": {
                        "session": { "$ref": "#/components/schemas/SessionInfo" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_READ,
                summary: "Read terminal screen or raw output",
                description: "Reads VT100-rendered plain text (scrollback + active viewport) or raw ring-buffer bytes from a session.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("lines", false, "Maximum number of trailing lines to return.", json!({ "type": "integer", "minimum": 1 })),
                    param("raw", false, "Return raw ring-buffer output instead of rendered VT100 text.", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "readResult",
                result_desc: "Rendered or raw terminal output.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "raw", "content", "cols", "rows", "truncated"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "raw": { "type": "boolean" },
                        "content": { "type": "string" },
                        "cols": { "type": "integer", "minimum": 1 },
                        "rows": { "type": "integer", "minimum": 1 },
                        "truncated": { "type": "boolean" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_SEND,
                summary: "Send input to a session",
                description: "Writes text (with optional trailing CR) and/or named special keys to a running session's PTY stdin.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("text", false, "UTF-8 text to send to PTY stdin.", json!({ "type": "string" })),
                    param("no_enter", false, "Suppress appending CR after text.", json!({ "type": "boolean", "default": false })),
                    param("keys", false, "Named special keys (e.g., enter, ctrl-c, ctrl-d, esc, tab, up, down).", json!({ "type": "array", "items": { "type": "string" } }))
                ]),
                result_name: "sendResult",
                result_desc: "Number of bytes written to the PTY.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "bytes_written"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "bytes_written": { "type": "integer", "minimum": 0 }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("SessionAlreadyExited")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_DELIVER,
                summary: "Deliver an automated message with draft protection and blocked guard",
                description: "Safely delivers UTF-8 text to a live session while deferring behind active interactive user drafts or bracketed pastes, refusing blocked sessions by default, serializing concurrent deliveries in FIFO order, and deduplicating by idempotency_key.",
                params: json!([
                    param("target", true, "Session short address (e.g., t1), name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("text", true, "UTF-8 message text to deliver to PTY stdin.", json!({ "type": "string" })),
                    param("no_enter", false, "Suppress appending CR after text (default false).", json!({ "type": "boolean", "default": false })),
                    param("idempotency_key", false, "Optional deduplication key; duplicate queued or delivered keys return duplicate_ignored.", json!({ "type": "string" })),
                    param("timeout_ms", false, "Maximum wait duration in ms while user is typing (0 = non-blocking queue; default max(30000, hold + 5000)).", json!({ "type": "integer", "minimum": 0 })),
                    param("quiet_ms", false, "Explicit draft hold window in ms; omitted = max(1500, draft_wait_secs from <state_dir>/config.toml, default 60 s).", json!({ "type": "integer", "minimum": 0 })),
                    param("allow_while_blocked", false, "Permit automated delivery while session is blocked (default false).", json!({ "type": "boolean", "default": false })),
                    param("envelope", false, "Agent-to-agent envelope; the daemon wraps text as <wells from=... reply=...> and moves long bodies to a file.", json!({
                        "type": "object",
                        "required": ["from"],
                        "properties": {
                            "from": { "type": "string" },
                            "msg": { "type": "string" },
                            "reply": { "type": "string" },
                            "event": { "type": "string" },
                            "team": { "type": "string" },
                            "to": { "type": "string" }
                        }
                    }))
                ]),
                result_name: "deliverResult",
                result_desc: "Structured delivery outcome (sent, queued, timed_out, cancelled, blocked_refused, or duplicate_ignored).",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "delivery_id", "status", "bytes_written"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "delivery_id": { "type": "string" },
                        "status": { "$ref": "#/components/schemas/DeliveryStatus" },
                        "bytes_written": { "type": "integer", "minimum": 0 },
                        "waited_ms": { "type": "integer", "minimum": 0, "default": 0 },
                        "queued_depth": { "type": "integer", "minimum": 0, "default": 0 },
                        "reason": { "type": "string" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("SessionAlreadyExited")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_DELIVER_CANCEL,
                summary: "Cancel queued managed deliveries for a session",
                description: "Cancels a specific queued delivery by delivery_id, or all queued deliveries for target when delivery_id is omitted.",
                params: json!([
                    param("target", true, "Session short address (e.g., t1), name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("delivery_id", false, "Optional specific queued delivery ID to cancel; omit to cancel all queued deliveries.", json!({ "type": "string" }))
                ]),
                result_name: "deliverCancelResult",
                result_desc: "Number of queued deliveries cancelled.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "cancelled"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "cancelled": { "type": "integer", "minimum": 0 }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_RESIZE,
                summary: "Resize a session PTY",
                description: "Synchronizes both the macOS PTY master and VT100 emulator dimensions.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("cols", true, "New terminal width in columns.", json!({ "type": "integer", "minimum": 1 })),
                    param("rows", true, "New terminal height in rows.", json!({ "type": "integer", "minimum": 1 }))
                ]),
                result_name: "resizeResult",
                result_desc: "Applied terminal dimensions.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "cols", "rows"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "cols": { "type": "integer", "minimum": 1 },
                        "rows": { "type": "integer", "minimum": 1 }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("SessionAlreadyExited")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_REPORT,
                summary: "Report out-of-band agent status",
                description: "Updates a session's semantic AgentStatus without requiring a controlling TTY (used by `wells report` hooks).",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("state", true, "Semantic agent state (idle, working, blocked/needs_you, done, error).", json!({ "$ref": "#/components/schemas/AgentState" })),
                    param("app", false, "Optional reporting app name (e.g., claude).", json!({ "type": "string" })),
                    param("message", false, "Optional human-readable status message.", json!({ "type": "string" })),
                    param("session_hash", false, "Optional vendor-native session/conversation hash to bind.", json!({ "type": "string" })),
                    param("task_summary", false, "Optional short summary of the current task.", json!({ "type": "string" })),
                    param("choices", false, "Optional suggested quick-reply choices (e.g., [\"y\", \"n\"]).", json!({ "type": "array", "items": { "type": "string" } }))
                ]),
                result_name: "reportResult",
                result_desc: "Updated AgentStatus for the session.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "status"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "status": { "$ref": "#/components/schemas/AgentStatus" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("InvalidState")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_QUICK_REPLY,
                summary: "Send a quick reply and clear attention state",
                description: "Writes reply text (with optional trailing CR) to a running session's PTY stdin, clears any active attention state, and transitions semantic status back to working.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("text", true, "UTF-8 reply text to write to PTY stdin.", json!({ "type": "string" })),
                    param("no_enter", false, "Suppress appending CR after text.", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "quickReplyResult",
                result_desc: "Bytes written and resulting AgentStatus for the session.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "bytes_written", "status"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "bytes_written": { "type": "integer", "minimum": 0 },
                        "status": { "$ref": "#/components/schemas/AgentStatus" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("SessionAlreadyExited")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_UPDATE_META,
                summary: "Update session identity, team metadata, or native session hash",
                description: "Updates mutable cross-vendor agent metadata fields (agent_kind, team_id, team_name, role, parent_session_id, agent_session_hash, task_summary, worktree_path), persists the updated record, and emits session_meta_updated.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("agent_kind", false, "Updated coding-agent kind.", json!({ "$ref": "#/components/schemas/AgentKind" })),
                    param("team_id", false, "Updated team identifier.", json!({ "type": "string" })),
                    param("team_name", false, "Updated human-readable team name.", json!({ "type": "string" })),
                    param("role", false, "Updated team role (solo, lead, worker).", json!({ "$ref": "#/components/schemas/TeamRole" })),
                    param("parent_session_id", false, "Updated parent session ID.", json!({ "$ref": "#/components/schemas/SessionId" })),
                    param("agent_session_hash", false, "Updated vendor-native session/conversation hash.", json!({ "type": "string" })),
                    param("task_summary", false, "Updated short task summary.", json!({ "type": "string" })),
                    param("worktree_path", false, "Updated git worktree path.", json!({ "type": "string" }))
                ]),
                result_name: "updateMetaResult",
                result_desc: "Updated session metadata snapshot.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session"],
                    "properties": {
                        "session": { "$ref": "#/components/schemas/SessionInfo" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_LABEL,
                summary: "Set or remove session labels",
                description: "Atomically sets and/or removes key=value labels on a session, persists the updated record, and emits session_meta_updated.",
                params: json!([
                    param("target", true, "Session short address (e.g., t1), name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("set", false, "Map of label keys to values to set or overwrite.", json!({ "type": "object", "additionalProperties": { "type": "string" } })),
                    param("remove", false, "List of label keys to remove.", json!({ "type": "array", "items": { "type": "string" } }))
                ]),
                result_name: "labelResult",
                result_desc: "Session ID, short address, and resulting label map.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "address": { "type": "string" },
                        "labels": { "type": "object", "additionalProperties": { "type": "string" } }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_ADOPT,
                summary: "Adopt a live standalone session into a team",
                description: "Atomically adds an exact live standalone session ID to an existing team or creates a team with that session as lead, preserving the running PTY.",
                params: json!([
                    param("session_id", true, "Exact stable ID of the live standalone session.", json!({ "$ref": "#/components/schemas/SessionId" })),
                    param("team", true, "Exact team ID when create_team is false; otherwise the new team name.", json!({ "type": "string" })),
                    param("create_team", false, "Create a new team with the adopted session as lead (default false).", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "adoptResult",
                result_desc: "Updated session and team identity.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session", "team_id", "team_name"],
                    "properties": {
                        "session": { "$ref": "#/components/schemas/SessionInfo" },
                        "team_id": { "type": "string" },
                        "team_name": { "type": "string" }
                    }
                }),
                errors: json!([error_ref("InvalidParams"), error_ref("SessionNotFound"), error_ref("SessionAlreadyExited"), error_ref("InvalidState"), error_ref("InternalError")]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_WAIT,
                summary: "Wait for session state transition",
                description: "Race-free blocking wait that resolves when a session enters one of the requested states or exits.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("states", false, "List of wait conditions (idle, working, blocked, done, error, exited).", json!({ "type": "array", "items": { "$ref": "#/components/schemas/WaitCondition" } })),
                    param("timeout_ms", false, "Optional timeout in milliseconds.", json!({ "type": "integer", "minimum": 0 }))
                ]),
                result_name: "waitResult",
                result_desc: "Session metadata and matched wait condition.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session", "matched"],
                    "properties": {
                        "session": { "$ref": "#/components/schemas/SessionInfo" },
                        "matched": { "$ref": "#/components/schemas/WaitCondition" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("Timeout")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_SUPERVISE,
                summary: "Supervise child jobs with output conditions, timed reports, and verifiable interrupts",
                description: "Monitors a set of explicit child targets or all children of a parent session until all/any reach target states, match a terminal output condition, time out, or are cancelled. Reports per-child exit codes, periodic progress snapshots, and verifiable killpg interrupt results.",
                params: json!([
                    param("supervision_id", false, "Optional client-supplied supervision ID (auto-assigned sup-N when omitted).", json!({ "type": "string" })),
                    param("targets", false, "Explicit list of child targets (short address, name, ID, or unique prefix).", json!({ "type": "array", "items": { "type": "string" } })),
                    param("parent", false, "Parent session target; when targets is empty, supervises all children of parent.", json!({ "type": "string" })),
                    param("mode", false, "Completion semantics: all (default) or any.", json!({ "$ref": "#/components/schemas/SuperviseMode" })),
                    param("states", false, "Watched conditions (defaults to [exited, blocked, done, error]).", json!({ "type": "array", "items": { "$ref": "#/components/schemas/WaitCondition" } })),
                    param("output_match", false, "Optional substring or regex output condition across watched children.", json!({ "$ref": "#/components/schemas/OutputCondition" })),
                    param("timeout_ms", false, "Optional supervision deadline in milliseconds.", json!({ "type": "integer", "minimum": 0 })),
                    param("report_interval_ms", false, "Optional periodic progress report interval in milliseconds.", json!({ "type": "integer", "minimum": 1 })),
                    param("interrupt_on_timeout", false, "Terminate still-running children via killpg when timeout_ms elapses (default false).", json!({ "type": "boolean", "default": false })),
                    param("interrupt_grace_ms", false, "Grace period in milliseconds between SIGTERM and SIGKILL during interrupt.", json!({ "type": "integer", "minimum": 0 })),
                    param("force_interrupt", false, "Escalate immediately to SIGKILL during interrupt (default false).", json!({ "type": "boolean", "default": false })),
                    param("notify_parent", false, "Optional toggle applied to the parent session's automatic child notification flag.", json!({ "type": "boolean" }))
                ]),
                result_name: "superviseResult",
                result_desc: "Structured supervision outcome with per-child exit codes, timed reports, and verifiable interrupt report.",
                result_schema: json!({
                    "type": "object",
                    "required": ["supervision_id", "status", "mode", "elapsed_ms", "children"],
                    "properties": {
                        "supervision_id": { "type": "string" },
                        "status": { "$ref": "#/components/schemas/SuperviseStatus" },
                        "mode": { "$ref": "#/components/schemas/SuperviseMode" },
                        "parent_session_id": { "$ref": "#/components/schemas/SessionId" },
                        "elapsed_ms": { "type": "integer", "minimum": 0 },
                        "trigger_session_id": { "$ref": "#/components/schemas/SessionId" },
                        "output_match": { "$ref": "#/components/schemas/OutputMatchResult" },
                        "children": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/ChildJobStatus" }
                        },
                        "reports": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/SuperviseProgressReport" }
                        },
                        "interrupt": { "$ref": "#/components/schemas/InterruptReport" },
                        "reason": { "type": "string" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("InvalidState"),
                    error_ref("InternalError")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_SUPERVISE_CANCEL,
                summary: "Cancel active supervision(s) with optional verifiable child interrupt",
                description: "Cancels a specific supervision by supervision_id or all active supervisions, optionally terminating still-running watched children via killpg and returning verifiable termination proof.",
                params: json!([
                    param("supervision_id", false, "Optional specific supervision ID to cancel; omit to cancel all active supervisions.", json!({ "type": "string" })),
                    param("interrupt_children", false, "Terminate still-running watched children via killpg (default false).", json!({ "type": "boolean", "default": false })),
                    param("grace_ms", false, "Grace period in milliseconds between SIGTERM and SIGKILL.", json!({ "type": "integer", "minimum": 0 })),
                    param("force", false, "Send SIGKILL immediately without waiting for SIGTERM (default false).", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "superviseCancelResult",
                result_desc: "Cancelled supervision IDs and optional verifiable interrupt report.",
                result_schema: json!({
                    "type": "object",
                    "required": ["cancelled_ids", "cancelled_count"],
                    "properties": {
                        "cancelled_ids": { "type": "array", "items": { "type": "string" } },
                        "cancelled_count": { "type": "integer", "minimum": 0 },
                        "interrupt": { "$ref": "#/components/schemas/InterruptReport" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("InternalError")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_PARENT_NOTIFY,
                summary: "Query or toggle draft-safe parent session notifications",
                description: "Queries or sets whether child exit and Needs You (Blocked) events automatically deliver draft-safe notifications to the target parent session via session.deliver.",
                params: json!([
                    param("target", true, "Parent session short address (e.g., t1), name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("enabled", false, "true to enable, false to disable, or omit to query current setting.", json!({ "type": "boolean" })),
                    param("quiet_ms", false, "Optional draft inactivity window override in milliseconds for parent notifications.", json!({ "type": "integer", "minimum": 0 }))
                ]),
                result_name: "parentNotifyResult",
                result_desc: "Active parent notification configuration for the resolved session.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "enabled", "quiet_ms"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "enabled": { "type": "boolean" },
                        "quiet_ms": { "type": "integer", "minimum": 0 }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_PRESERVE,
                summary: "Query or configure explicit crash/restart preservation for a session",
                description: "Marks a session as explicitly preserved across daemon restarts or crashes, optionally configuring a user-specified resume command, or queries its current preservation and last_cwd metadata.",
                params: json!([
                    param("target", true, "Session short address (e.g., t1), name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("preserved", false, "true to opt in to preservation, false to opt out, or omit to query current state.", json!({ "type": "boolean" })),
                    param("resume_cmd", false, "Optional explicit user-configured resume command string.", json!({ "type": "string" })),
                    param("clear_resume_cmd", false, "If true, clears any previously configured explicit resume command.", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "preserveResult",
                result_desc: "Current preservation opt-in state, last_cwd, and recovery metadata.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "preserved", "last_cwd", "manual_terminated"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "address": { "type": "string" },
                        "name": { "type": "string" },
                        "preserved": { "type": "boolean" },
                        "last_cwd": { "type": "string" },
                        "recovery_command": { "type": "string" },
                        "recovery_source": { "$ref": "#/components/schemas/RecoverySource" },
                        "manual_terminated": { "type": "boolean" },
                        "recovered_from_session_id": { "$ref": "#/components/schemas/SessionId" },
                        "warnings": { "type": "array", "items": { "type": "string" } }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("InternalError")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_RECOVER,
                summary: "Recover preserved sessions after daemon crash or restart",
                description: "Evaluates persisted preserved session records through trust validation and stale-directory fallback, skips manually terminated and already-running sessions with idempotent duplicate-start protection, and rebuilds eligible sessions (or returns a dry-run plan).",
                params: json!([
                    param("target", false, "Optional specific persisted session ID, name, or unique prefix; omit to evaluate all preserved records.", json!({ "type": "string" })),
                    param("dry_run", false, "If true, compute and return recovery plans and warnings without spawning sessions.", json!({ "type": "boolean", "default": false })),
                    param("include_exited", false, "If true, allow recovering preserved sessions that exited cleanly before shutdown (manually terminated sessions remain excluded).", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "recoverResult",
                result_desc: "Structured summary of recovered sessions, skipped sessions with reasons, and warnings.",
                result_schema: json!({
                    "type": "object",
                    "required": ["dry_run", "recovered", "skipped"],
                    "properties": {
                        "dry_run": { "type": "boolean" },
                        "recovered": { "type": "array", "items": { "$ref": "#/components/schemas/RecoveredSessionInfo" } },
                        "skipped": { "type": "array", "items": { "$ref": "#/components/schemas/SkippedRecoveryInfo" } },
                        "warnings": { "type": "array", "items": { "type": "string" } }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("InternalError")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_KILL,
                summary: "Terminate a session process group",
                description: "Sends SIGTERM to the session's process group, waits for grace_ms, then escalates to SIGKILL.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("grace_ms", false, "Grace period in milliseconds before SIGKILL escalation.", json!({ "type": "integer", "minimum": 0 })),
                    param("force", false, "Send SIGKILL immediately without waiting.", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "killResult",
                result_desc: "Updated session metadata and whether SIGKILL escalation occurred.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session", "escalated_sigkill"],
                    "properties": {
                        "session": { "$ref": "#/components/schemas/SessionInfo" },
                        "escalated_sigkill": { "type": "boolean" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("SessionAlreadyExited")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_REMOVE,
                summary: "Remove a session from registry",
                description: "Deletes an exited session record, or kills and removes a running session when force=true.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("force", false, "Force kill if the session is still running.", json!({ "type": "boolean", "default": false }))
                ]),
                result_name: "removeResult",
                result_desc: "Removal confirmation.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session_id", "removed"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "removed": { "type": "boolean" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("InvalidState")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::SESSION_ATTACH,
                summary: "Attach interactively to a session",
                description: "Resizes the session, sends an initial `session.snapshot` notification, and streams bidirectional `session.output` / `session.input` notifications.",
                params: json!([
                    param("target", true, "Session name, exact ID, or unique ID prefix.", json!({ "type": "string" })),
                    param("cols", true, "Client terminal width in columns.", json!({ "type": "integer", "minimum": 1 })),
                    param("rows", true, "Client terminal height in rows.", json!({ "type": "integer", "minimum": 1 }))
                ]),
                result_name: "attachResult",
                result_desc: "Attached session metadata and negotiated terminal size.",
                result_schema: json!({
                    "type": "object",
                    "required": ["session", "cols", "rows"],
                    "properties": {
                        "session": { "$ref": "#/components/schemas/SessionInfo" },
                        "cols": { "type": "integer", "minimum": 1 },
                        "rows": { "type": "integer", "minimum": 1 }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget"),
                    error_ref("SessionAlreadyExited")
                ]),
            }),
            rpc_method(MethodSpec {
                name: method::EVENTS_SUBSCRIBE,
                summary: "Subscribe to real-time daemon events",
                description: "Streams `events.notification` JSON-RPC notifications for session lifecycle and status changes.",
                params: json!([
                    param("target", false, "Optional session name, ID, or prefix filter.", json!({ "type": "string" }))
                ]),
                result_name: "subscribeResult",
                result_desc: "Subscription confirmation.",
                result_schema: json!({
                    "type": "object",
                    "required": ["subscribed"],
                    "properties": {
                        "subscribed": { "type": "boolean" }
                    }
                }),
                errors: json!([
                    error_ref("InvalidParams"),
                    error_ref("SessionNotFound"),
                    error_ref("AmbiguousTarget")
                ]),
            }),
        ],
        "components": {
            "errors": {
                "ParseError": { "code": error_code::PARSE_ERROR, "message": "Parse error" },
                "InvalidRequest": { "code": error_code::INVALID_REQUEST, "message": "Invalid Request" },
                "MethodNotFound": { "code": error_code::METHOD_NOT_FOUND, "message": "Method not found" },
                "InvalidParams": { "code": error_code::INVALID_PARAMS, "message": "Invalid params" },
                "InternalError": { "code": error_code::INTERNAL_ERROR, "message": "Internal error" },
                "SessionNotFound": { "code": error_code::SESSION_NOT_FOUND, "message": "Session not found" },
                "DuplicateSessionName": { "code": error_code::DUPLICATE_SESSION_NAME, "message": "Duplicate session name" },
                "SessionAlreadyExited": { "code": error_code::SESSION_ALREADY_EXITED, "message": "Session already exited" },
                "InvalidState": { "code": error_code::INVALID_STATE, "message": "Invalid state" },
                "Timeout": { "code": error_code::TIMEOUT, "message": "Operation timed out" },
                "AmbiguousTarget": { "code": error_code::AMBIGUOUS_TARGET, "message": "Ambiguous session target" }
            },
            "schemas": {
                "SessionId": {
                    "type": "string",
                    "description": "Opaque unique identifier assigned to each session."
                },
                "AgentKind": {
                    "type": "string",
                    "description": "Coding agent vendor/runtime kind: agy, claude, codex, grok, gemini, cursor, opencode, shell, or a custom lowercase identifier."
                },
                "TeamRole": {
                    "type": "string",
                    "enum": ["solo", "lead", "worker"],
                    "description": "Collaboration role within an agent team."
                },
                "SessionMeta": {
                    "type": "object",
                    "properties": {
                        "agent_kind": { "$ref": "#/components/schemas/AgentKind" },
                        "team_id": { "type": "string" },
                        "team_name": { "type": "string" },
                        "role": { "$ref": "#/components/schemas/TeamRole" },
                        "parent_session_id": { "$ref": "#/components/schemas/SessionId" },
                        "agent_session_hash": { "type": "string" },
                        "task_summary": { "type": "string" },
                        "worktree_path": { "type": "string" },
                        "foreground_agent": { "$ref": "#/components/schemas/AgentKind", "description": "Transient foreground identity; omitted when unknown and never persisted." }
                    }
                },
                "AgentState": {
                    "type": "string",
                    "enum": ["idle", "working", "blocked", "done", "error"],
                    "description": "Semantic agent state; inputs normalize 'needs_you' / 'needs-you' (case-insensitive) to 'blocked'."
                },
                "WaitCondition": {
                    "type": "string",
                    "enum": ["idle", "working", "blocked", "done", "error", "exited"]
                },
                "DeliveryStatus": {
                    "type": "string",
                    "enum": ["sent", "queued", "timed_out", "cancelled", "blocked_refused", "duplicate_ignored"],
                    "description": "Outcome status of a managed session.deliver call."
                },
                "SuperviseMode": {
                    "type": "string",
                    "enum": ["all", "any"],
                    "description": "Completion aggregation semantics for session.supervise."
                },
                "SuperviseStatus": {
                    "type": "string",
                    "enum": ["completed", "failed", "needs_you", "output_matched", "timed_out", "interrupted"],
                    "description": "Final outcome status returned by session.supervise."
                },
                "OutputCondition": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string" },
                        "regex": { "type": "boolean", "default": false },
                        "raw": { "type": "boolean", "default": false }
                    }
                },
                "OutputMatchResult": {
                    "type": "object",
                    "required": ["session_id", "pattern", "regex", "matched_line"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "address": { "type": "string" },
                        "name": { "type": "string" },
                        "pattern": { "type": "string" },
                        "regex": { "type": "boolean" },
                        "matched_line": { "type": "string" }
                    }
                },
                "ChildJobStatus": {
                    "type": "object",
                    "required": ["session_id", "process", "status", "completed", "failed", "needs_you"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "address": { "type": "string" },
                        "name": { "type": "string" },
                        "process": { "$ref": "#/components/schemas/ProcessState" },
                        "status": { "$ref": "#/components/schemas/AgentStatus" },
                        "exit_code": { "type": "integer" },
                        "signal": { "type": "string" },
                        "matched_condition": { "$ref": "#/components/schemas/WaitCondition" },
                        "completed": { "type": "boolean" },
                        "failed": { "type": "boolean" },
                        "needs_you": { "type": "boolean" },
                        "last_line": { "type": "string" }
                    }
                },
                "SuperviseProgressReport": {
                    "type": "object",
                    "required": ["elapsed_ms", "timestamp_ms", "running_count", "completed_count", "failed_count", "blocked_count", "children"],
                    "properties": {
                        "elapsed_ms": { "type": "integer", "minimum": 0 },
                        "timestamp_ms": { "type": "integer", "minimum": 0 },
                        "running_count": { "type": "integer", "minimum": 0 },
                        "completed_count": { "type": "integer", "minimum": 0 },
                        "failed_count": { "type": "integer", "minimum": 0 },
                        "blocked_count": { "type": "integer", "minimum": 0 },
                        "children": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/ChildJobStatus" }
                        }
                    }
                },
                "InterruptAction": {
                    "type": "string",
                    "enum": ["already_exited", "signalled_sigterm", "escalated_sigkill", "not_signalled", "failed"]
                },
                "ChildInterruptResult": {
                    "type": "object",
                    "required": ["session_id", "action", "verified_terminated", "process_group_alive"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "address": { "type": "string" },
                        "name": { "type": "string" },
                        "action": { "$ref": "#/components/schemas/InterruptAction" },
                        "verified_terminated": { "type": "boolean" },
                        "process_group_alive": { "type": "boolean" },
                        "exit_code": { "type": "integer" },
                        "signal": { "type": "string" },
                        "error": { "type": "string" }
                    }
                },
                "InterruptReport": {
                    "type": "object",
                    "required": ["requested", "all_terminated", "children"],
                    "properties": {
                        "requested": { "type": "boolean" },
                        "all_terminated": { "type": "boolean" },
                        "children": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/ChildInterruptResult" }
                        }
                    }
                },
                "AttentionInfo": {
                    "type": "object",
                    "required": ["since_ms"],
                    "properties": {
                        "reason": { "type": "string" },
                        "choices": { "type": "array", "items": { "type": "string" } },
                        "since_ms": { "type": "integer", "minimum": 0 },
                        "inferred": { "type": "boolean", "default": false }
                    }
                },
                "AgentStatus": {
                    "type": "object",
                    "required": ["state", "updated_at_ms"],
                    "properties": {
                        "state": { "$ref": "#/components/schemas/AgentState" },
                        "app": { "type": "string" },
                        "message": { "type": "string" },
                        "updated_at_ms": { "type": "integer", "minimum": 0 },
                        "attention": { "$ref": "#/components/schemas/AttentionInfo" }
                    }
                },
                "ProcessState": {
                    "oneOf": [
                        {
                            "type": "object",
                            "required": ["kind"],
                            "properties": { "kind": { "const": "starting" } }
                        },
                        {
                            "type": "object",
                            "required": ["kind", "pid"],
                            "properties": {
                                "kind": { "const": "running" },
                                "pid": { "type": "integer", "minimum": 0 }
                            }
                        },
                        {
                            "type": "object",
                            "required": ["kind", "exited_at_ms"],
                            "properties": {
                                "kind": { "const": "exited" },
                                "exit_code": { "type": "integer" },
                                "signal": { "type": "string" },
                                "exited_at_ms": { "type": "integer", "minimum": 0 }
                            }
                        }
                    ]
                },
                "SessionInfo": {
                    "type": "object",
                    "required": ["id", "command", "cwd", "cols", "rows", "created_at_ms", "process", "status"],
                    "properties": {
                        "id": { "$ref": "#/components/schemas/SessionId" },
                        "address": { "type": "string", "description": "Monotonic short terminal address (e.g., t1, t2); never reused." },
                        "name": { "type": "string" },
                        "labels": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Arbitrary key=value labels attached to the session." },
                        "command": { "type": "array", "items": { "type": "string" } },
                        "cwd": { "type": "string" },
                        "cols": { "type": "integer", "minimum": 1 },
                        "rows": { "type": "integer", "minimum": 1 },
                        "created_at_ms": { "type": "integer", "minimum": 0 },
                        "process": { "$ref": "#/components/schemas/ProcessState" },
                        "status": { "$ref": "#/components/schemas/AgentStatus" },
                        "meta": { "$ref": "#/components/schemas/SessionMeta" }
                    }
                },
                "DaemonEvent": {
                    "oneOf": [
                        {
                            "type": "object",
                            "required": ["event", "session", "timestamp_ms"],
                            "properties": {
                                "event": { "const": "session_spawned" },
                                "session": { "$ref": "#/components/schemas/SessionInfo" },
                                "timestamp_ms": { "type": "integer", "minimum": 0 }
                            }
                        },
                        {
                            "type": "object",
                            "required": ["event", "session_id", "previous", "current", "timestamp_ms"],
                            "properties": {
                                "event": { "const": "session_status_changed" },
                                "session_id": { "$ref": "#/components/schemas/SessionId" },
                                "name": { "type": "string" },
                                "previous": { "$ref": "#/components/schemas/AgentStatus" },
                                "current": { "$ref": "#/components/schemas/AgentStatus" },
                                "timestamp_ms": { "type": "integer", "minimum": 0 }
                            }
                        },
                        {
                            "type": "object",
                            "required": ["event", "session_id", "meta", "timestamp_ms"],
                            "properties": {
                                "event": { "const": "session_meta_updated" },
                                "session_id": { "$ref": "#/components/schemas/SessionId" },
                                "name": { "type": "string" },
                                "meta": { "$ref": "#/components/schemas/SessionMeta" },
                                "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                                "timestamp_ms": { "type": "integer", "minimum": 0 }
                            }
                        },
                        {
                            "type": "object",
                            "required": ["event", "session_id", "timestamp_ms"],
                            "properties": {
                                "event": { "const": "session_exited" },
                                "session_id": { "$ref": "#/components/schemas/SessionId" },
                                "name": { "type": "string" },
                                "exit_code": { "type": "integer" },
                                "signal": { "type": "string" },
                                "timestamp_ms": { "type": "integer", "minimum": 0 }
                            }
                        },
                        {
                            "type": "object",
                            "required": ["event", "session_id", "timestamp_ms"],
                            "properties": {
                                "event": { "const": "session_removed" },
                                "session_id": { "$ref": "#/components/schemas/SessionId" },
                                "name": { "type": "string" },
                                "timestamp_ms": { "type": "integer", "minimum": 0 }
                            }
                        }
                    ]
                },
                "RecoverySource": {
                    "type": "string",
                    "enum": ["user_explicit", "agent_adapter", "osc7577", "original_command", "shell_fallback"],
                    "description": "Trust source describing how a preserved session's recovery command was chosen."
                },
                "RecoverySkipReason": {
                    "type": "string",
                    "enum": [
                        "already_running",
                        "manually_terminated",
                        "not_preserved",
                        "exited_cleanly",
                        "invalid_command",
                        "owner_alive",
                        "already_recovered"
                    ],
                    "description": "Reason why a persisted session record was skipped during recovery."
                },
                "RecoveredSessionInfo": {
                    "type": "object",
                    "required": ["source_session_id", "cwd", "command", "source"],
                    "properties": {
                        "source_session_id": { "$ref": "#/components/schemas/SessionId" },
                        "new_session_id": { "$ref": "#/components/schemas/SessionId" },
                        "address": { "type": "string" },
                        "name": { "type": "string" },
                        "cwd": { "type": "string" },
                        "original_cwd": { "type": "string" },
                        "command": { "type": "array", "items": { "type": "string" } },
                        "source": { "$ref": "#/components/schemas/RecoverySource" },
                        "warnings": { "type": "array", "items": { "type": "string" } }
                    }
                },
                "SkippedRecoveryInfo": {
                    "type": "object",
                    "required": ["session_id", "reason", "detail"],
                    "properties": {
                        "session_id": { "$ref": "#/components/schemas/SessionId" },
                        "name": { "type": "string" },
                        "reason": { "$ref": "#/components/schemas/RecoverySkipReason" },
                        "detail": { "type": "string" }
                    }
                }
            }
        },
        "x-notifications": [
            {
                "name": notification::SESSION_INPUT,
                "direction": "client-to-server",
                "description": "Raw stdin bytes sent from an attached client to the session PTY."
            },
            {
                "name": notification::SESSION_OUTPUT,
                "direction": "server-to-client",
                "description": "Live raw PTY output bytes streamed from daemon to attached clients."
            },
            {
                "name": notification::SESSION_SNAPSHOT,
                "direction": "server-to-client",
                "description": "Initial formatted VT100 screen snapshot sent immediately after session.attach."
            },
            {
                "name": notification::EVENTS_NOTIFICATION,
                "direction": "server-to-client",
                "description": "Real-time DaemonEvent delivery streamed after events.subscribe."
            }
        ]
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::methods::{ALL_METHODS, ALL_NOTIFICATIONS};

    #[test]
    fn openrpc_schema_matches_all_defined_methods_without_duplicates() {
        let doc = openrpc_schema();

        assert_eq!(doc["openrpc"].as_str(), Some(OPENRPC_VERSION));
        assert_eq!(doc["info"]["version"].as_str(), Some(PROTOCOL_VERSION));
        assert!(doc["info"]["title"].as_str().is_some());

        let methods = doc["methods"].as_array().expect("methods array");
        assert_eq!(methods.len(), ALL_METHODS.len());

        let mut seen = BTreeSet::new();
        for m in methods {
            let name = m["name"].as_str().expect("method name string");
            assert!(seen.insert(name), "duplicate method in schema: {name}");
            assert!(
                m["summary"].as_str().is_some_and(|s| !s.is_empty()),
                "missing summary for {name}"
            );
            assert!(
                m["description"].as_str().is_some_and(|s| !s.is_empty()),
                "missing description for {name}"
            );
            assert!(m["params"].is_array(), "params must be array for {name}");
            assert!(m["result"].is_object(), "result must be object for {name}");
        }

        let expected: BTreeSet<&str> = ALL_METHODS.into_iter().collect();
        assert_eq!(seen, expected, "schema methods must match ALL_METHODS");
    }

    #[test]
    fn openrpc_schema_declares_all_standard_and_domain_errors_and_notifications() {
        let doc = openrpc_schema();

        let errors = doc["components"]["errors"]
            .as_object()
            .expect("components.errors object");
        let codes: BTreeSet<i32> = errors
            .values()
            .map(|entry| entry["code"].as_i64().expect("error code integer") as i32)
            .collect();

        for expected_code in [
            error_code::PARSE_ERROR,
            error_code::INVALID_REQUEST,
            error_code::METHOD_NOT_FOUND,
            error_code::INVALID_PARAMS,
            error_code::INTERNAL_ERROR,
            error_code::SESSION_NOT_FOUND,
            error_code::DUPLICATE_SESSION_NAME,
            error_code::SESSION_ALREADY_EXITED,
            error_code::INVALID_STATE,
            error_code::TIMEOUT,
            error_code::AMBIGUOUS_TARGET,
            error_code::LAYOUT_CONFLICT,
        ] {
            assert!(
                codes.contains(&expected_code),
                "missing error code {expected_code} in schema"
            );
        }

        let notifications = doc["x-notifications"]
            .as_array()
            .expect("x-notifications array");
        let notif_names: BTreeSet<&str> = notifications
            .iter()
            .map(|n| n["name"].as_str().expect("notification name"))
            .collect();
        let expected_notifs: BTreeSet<&str> = ALL_NOTIFICATIONS.into_iter().collect();
        assert_eq!(notif_names, expected_notifs);
    }

    #[test]
    fn openrpc_schema_includes_session_label_and_address_labels_fields() {
        let doc = openrpc_schema();
        let methods = doc["methods"].as_array().expect("methods array");
        let label_method = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_LABEL))
            .expect("session.label must exist in OpenRPC schema");
        let param_names: BTreeSet<&str> = label_method["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        assert!(param_names.contains("target"));
        assert!(param_names.contains("set"));
        assert!(param_names.contains("remove"));

        let session_props = &doc["components"]["schemas"]["SessionInfo"]["properties"];
        assert_eq!(session_props["address"]["type"].as_str(), Some("string"));
        assert_eq!(session_props["labels"]["type"].as_str(), Some("object"));
    }

    #[test]
    fn openrpc_schema_includes_session_deliver_and_cancel_methods() {
        let doc = openrpc_schema();
        let methods = doc["methods"].as_array().expect("methods array");
        let deliver = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_DELIVER))
            .expect("session.deliver must exist in OpenRPC schema");
        let param_names: BTreeSet<&str> = deliver["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        for expected in [
            "target",
            "text",
            "no_enter",
            "idempotency_key",
            "timeout_ms",
            "quiet_ms",
            "allow_while_blocked",
        ] {
            assert!(
                param_names.contains(expected),
                "missing param {expected} in session.deliver"
            );
        }

        let cancel = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_DELIVER_CANCEL))
            .expect("session.deliver_cancel must exist in OpenRPC schema");
        let cancel_params: BTreeSet<&str> = cancel["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        assert!(cancel_params.contains("target"));
        assert!(cancel_params.contains("delivery_id"));

        let status_enum = doc["components"]["schemas"]["DeliveryStatus"]["enum"]
            .as_array()
            .expect("DeliveryStatus enum");
        assert_eq!(status_enum.len(), 6);
    }

    #[test]
    fn openrpc_schema_includes_supervision_and_parent_notify_methods() {
        let doc = openrpc_schema();
        let methods = doc["methods"].as_array().expect("methods array");

        let supervise = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_SUPERVISE))
            .expect("session.supervise must exist in OpenRPC schema");
        let sup_params: BTreeSet<&str> = supervise["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        for expected in [
            "supervision_id",
            "targets",
            "parent",
            "mode",
            "states",
            "output_match",
            "timeout_ms",
            "report_interval_ms",
            "interrupt_on_timeout",
            "interrupt_grace_ms",
            "force_interrupt",
            "notify_parent",
        ] {
            assert!(
                sup_params.contains(expected),
                "missing param {expected} in session.supervise"
            );
        }

        let cancel = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_SUPERVISE_CANCEL))
            .expect("session.supervise_cancel must exist in OpenRPC schema");
        let cancel_params: BTreeSet<&str> = cancel["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        for expected in ["supervision_id", "interrupt_children", "grace_ms", "force"] {
            assert!(
                cancel_params.contains(expected),
                "missing param {expected} in session.supervise_cancel"
            );
        }

        let parent_notify = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_PARENT_NOTIFY))
            .expect("session.parent_notify must exist in OpenRPC schema");
        let pn_params: BTreeSet<&str> = parent_notify["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        for expected in ["target", "enabled", "quiet_ms"] {
            assert!(
                pn_params.contains(expected),
                "missing param {expected} in session.parent_notify"
            );
        }

        let schemas = doc["components"]["schemas"]
            .as_object()
            .expect("components.schemas object");
        for expected_schema in [
            "SuperviseMode",
            "SuperviseStatus",
            "OutputCondition",
            "OutputMatchResult",
            "ChildJobStatus",
            "SuperviseProgressReport",
            "InterruptAction",
            "ChildInterruptResult",
            "InterruptReport",
        ] {
            assert!(
                schemas.contains_key(expected_schema),
                "missing component schema {expected_schema}"
            );
        }
        assert_eq!(
            schemas["SuperviseStatus"]["enum"]
                .as_array()
                .expect("SuperviseStatus enum")
                .len(),
            6
        );
    }

    #[test]
    fn openrpc_schema_includes_preserve_and_recover_methods() {
        let doc = openrpc_schema();
        let methods = doc["methods"].as_array().expect("methods array");

        let preserve = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_PRESERVE))
            .expect("session.preserve must exist in OpenRPC schema");
        let preserve_params: BTreeSet<&str> = preserve["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        for expected in ["target", "preserved", "resume_cmd", "clear_resume_cmd"] {
            assert!(
                preserve_params.contains(expected),
                "missing param {expected} in session.preserve"
            );
        }

        let recover = methods
            .iter()
            .find(|m| m["name"].as_str() == Some(method::SESSION_RECOVER))
            .expect("session.recover must exist in OpenRPC schema");
        let recover_params: BTreeSet<&str> = recover["params"]
            .as_array()
            .expect("params array")
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        for expected in ["target", "dry_run", "include_exited"] {
            assert!(
                recover_params.contains(expected),
                "missing param {expected} in session.recover"
            );
        }

        let schemas = doc["components"]["schemas"]
            .as_object()
            .expect("components.schemas object");
        for expected_schema in [
            "RecoverySource",
            "RecoverySkipReason",
            "RecoveredSessionInfo",
            "SkippedRecoveryInfo",
        ] {
            assert!(
                schemas.contains_key(expected_schema),
                "missing component schema {expected_schema}"
            );
        }
        assert_eq!(
            schemas["RecoverySource"]["enum"]
                .as_array()
                .expect("RecoverySource enum")
                .len(),
            5
        );
        assert_eq!(
            schemas["RecoverySkipReason"]["enum"]
                .as_array()
                .expect("RecoverySkipReason enum")
                .len(),
            7
        );
    }
}
