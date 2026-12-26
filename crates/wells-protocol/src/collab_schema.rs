use serde_json::{Map, Value, json};

use super::{COLLAB_EVENT_NOTIFICATION, collab_error, collab_method, limits};

struct Spec {
    name: &'static str,
    summary: &'static str,
    description: &'static str,
    params: Vec<Value>,
    result: Value,
    errors: &'static [&'static str],
}

const OWNED_TARGET_ERRORS: &[&str] = &[
    "InvalidParams",
    "UnknownCollaborator",
    "BadCollaboratorToken",
    "CallFromSession",
    "NotOwned",
    "SessionNotFound",
    "SessionAlreadyExited",
    "AmbiguousTarget",
    "InternalError",
];
const AUTH_ERRORS: &[&str] = &[
    "InvalidParams",
    "UnknownCollaborator",
    "BadCollaboratorToken",
    "CallFromSession",
    "InternalError",
];

fn param(name: &str, required: bool, description: &str, schema: Value) -> Value {
    json!({ "name": name, "required": required, "description": description, "schema": schema })
}

fn text(name: &str, required: bool, description: &str) -> Value {
    param(name, required, description, json!({ "type": "string" }))
}

fn list(name: &str, required: bool, description: &str, items: Value) -> Value {
    param(
        name,
        required,
        description,
        json!({ "type": "array", "items": items }),
    )
}

fn authed(rest: Vec<Value>) -> Vec<Value> {
    [
        text("as", true, "Collaborator id the caller acts as."),
        text(
            "token",
            true,
            "Collaborator token read from <state_dir>/collab/<id>/token.",
        ),
    ]
    .into_iter()
    .chain(rest)
    .collect()
}

fn task_param() -> Value {
    text(
        "task",
        true,
        "Task id, or the name, address or id of a session owned by an open task.",
    )
}

fn object(required: &[&str]) -> Value {
    json!({ "type": "object", "required": required })
}

fn task_schema() -> Value {
    object(&[
        "task_id",
        "owner",
        "session_id",
        "name",
        "cwd",
        "agent",
        "state",
        "created_at_ms",
    ])
}

fn message_schema() -> Value {
    object(&[
        "msg_id",
        "task_id",
        "direction",
        "state",
        "created_at_ms",
        "updated_at_ms",
    ])
}

fn register_spec() -> Spec {
    Spec {
        name: collab_method::REGISTER,
        summary: "Register an external collaborator",
        description: "Creates (or with replace, re-issues) a collaborator and writes its token to a 0600 file. The token itself is never returned.",
        params: vec![
            text("id", true, "Lowercase slug identifying the collaborator."),
            list(
                "roots",
                true,
                "Absolute directories the collaborator may dispatch work into.",
                json!({ "type": "string" }),
            ),
            text("display", false, "Human-readable name."),
            text(
                "bind_session",
                false,
                "One managed session allowed to act as this collaborator while it lives.",
            ),
            param(
                "replace",
                false,
                "Replace an existing registration and rotate its token.",
                json!({ "type": "boolean", "default": false }),
            ),
        ],
        result: object(&["collaborator", "token_path", "created"]),
        errors: &[
            "InvalidParams",
            "CallFromSession",
            "SessionNotFound",
            "SessionAlreadyExited",
            "AmbiguousTarget",
            "InternalError",
        ],
    }
}

fn list_spec() -> Spec {
    Spec {
        name: collab_method::LIST,
        summary: "List external collaborators",
        description: "Returns every registered collaborator without tokens. Needs no token.",
        params: Vec::new(),
        result: object(&["collaborators"]),
        errors: &["InvalidParams", "InternalError"],
    }
}

fn registry_specs() -> Vec<Spec> {
    vec![register_spec(), list_spec()]
}

fn dispatch_spec() -> Spec {
    Spec {
        name: collab_method::DISPATCH,
        summary: "Start a worker owned by a collaborator",
        description: "Spawns a registered coding agent inside an allowed root and records the task. The first message is passed as the agent's launch argument. Repeating client_task_id returns the original task.",
        params: authed(vec![
            text("name", true, "Unique session name."),
            text(
                "cwd",
                true,
                "Absolute working directory inside a registered root.",
            ),
            text("agent", true, "Registered agent kind; shell is refused."),
            text("message", false, "First message for the worker."),
            text("client_task_id", false, "Caller-chosen deduplication id."),
        ]),
        result: task_schema(),
        errors: &[
            "InvalidParams",
            "UnknownCollaborator",
            "BadCollaboratorToken",
            "CallFromSession",
            "OutsideRoots",
            "AgentNotAllowed",
            "DuplicateSessionName",
            "InternalError",
        ],
    }
}

fn task_get_spec() -> Spec {
    Spec {
        name: collab_method::TASK_GET,
        summary: "Inspect one task",
        description: "Returns the task state, its last self-reported result and its newest messages.",
        params: authed(vec![task_param()]),
        result: task_schema(),
        errors: OWNED_TARGET_ERRORS,
    }
}

fn task_list_spec() -> Spec {
    Spec {
        name: collab_method::TASK_LIST,
        summary: "List a collaborator's tasks",
        description: "Returns the collaborator's own tasks without their messages.",
        params: authed(vec![param(
            "include_closed",
            false,
            "Also return closed tasks.",
            json!({ "type": "boolean", "default": false }),
        )]),
        result: object(&["tasks"]),
        errors: AUTH_ERRORS,
    }
}

fn close_spec() -> Spec {
    Spec {
        name: collab_method::CLOSE,
        summary: "Close an owned task",
        description: "Terminates and removes the task's session and marks the task closed. Naming a descendant session ends only that session.",
        params: authed(vec![task_param()]),
        result: object(&["task_id", "session_id", "killed", "removed"]),
        errors: OWNED_TARGET_ERRORS,
    }
}

fn result_params() -> Vec<Value> {
    vec![
        text("session_id", true, "Session the caller runs in."),
        param(
            "status",
            true,
            "Outcome claimed by the worker.",
            json!({ "type": "string", "enum": ["done", "blocked", "failed"] }),
        ),
        text("summary", true, "Summary of the work."),
        text("branch", false, "Branch holding the work."),
        text("commit", false, "Commit, 7 to 40 hexadecimal digits."),
        list(
            "tests",
            false,
            "Test commands with their outcome.",
            object(&["command", "status"]),
        ),
        list(
            "artifacts",
            false,
            "Files produced by the task.",
            json!({ "type": "string" }),
        ),
        list(
            "blockers",
            false,
            "What prevents completion.",
            json!({ "type": "string" }),
        ),
    ]
}

fn result_submit_spec() -> Spec {
    Spec {
        name: collab_method::RESULT_SUBMIT,
        summary: "Submit a structured task result",
        description: "Worker side: records a self-reported result for the task that owns the calling session. Files must lie inside the task directory.",
        params: result_params(),
        result: object(&[
            "task_id",
            "status",
            "summary",
            "submitted_at_ms",
            "self_reported",
        ]),
        errors: &[
            "InvalidParams",
            "SessionMismatch",
            "NotOwned",
            "InvalidResult",
            "OutsideRoots",
            "InternalError",
        ],
    }
}

fn task_specs() -> Vec<Spec> {
    vec![
        dispatch_spec(),
        task_get_spec(),
        task_list_spec(),
        close_spec(),
        result_submit_spec(),
    ]
}

fn send_spec() -> Spec {
    Spec {
        name: collab_method::SEND,
        summary: "Send a message to an owned worker",
        description: "Delivers through session.deliver without blocking; later state changes arrive as delivery events. typed means the text was entered, not that the agent read it.",
        params: authed(vec![
            task_param(),
            text("text", true, "Message text."),
            text("client_msg_id", false, "Caller-chosen deduplication id."),
        ]),
        result: message_schema(),
        errors: OWNED_TARGET_ERRORS,
    }
}

fn read_spec() -> Spec {
    Spec {
        name: collab_method::READ,
        summary: "Read an owned worker's screen",
        description: "Returns the newest rendered terminal lines of an owned session.",
        params: authed(vec![
            task_param(),
            param(
                "lines",
                false,
                "Maximum number of lines.",
                json!({ "type": "integer", "minimum": 1, "maximum": limits::READ_LINES_MAX }),
            ),
        ]),
        result: object(&["task_id", "session_id", "content", "lines"]),
        errors: OWNED_TARGET_ERRORS,
    }
}

fn inbox_post_spec() -> Spec {
    Spec {
        name: collab_method::INBOX_POST,
        summary: "Post a message to a collaborator's mailbox",
        description: "Worker side: stores a message for the collaborator that owns the calling session's task. re marks the referenced message as replied.",
        params: vec![
            text("session_id", true, "Session the caller runs in."),
            text("collaborator", true, "Collaborator id."),
            text("text", true, "Message text."),
            text("re", false, "Message id being answered."),
        ],
        result: message_schema(),
        errors: &[
            "InvalidParams",
            "SessionMismatch",
            "UnknownCollaborator",
            "NotOwned",
            "InternalError",
        ],
    }
}

fn events_spec() -> Spec {
    Spec {
        name: collab_method::EVENTS,
        summary: "Replay or follow collaborator events",
        description: "Returns events after a cursor, at least once. With follow, replies once and then streams collab.event notifications on the same connection.",
        params: authed(vec![
            param(
                "since",
                true,
                "Return events with a higher seq, or start from the acknowledged cursor.",
                json!({ "oneOf": [
                        { "type": "integer", "minimum": 0 },
                        { "type": "string", "enum": ["acked"] }
                    ] }),
            ),
            param(
                "limit",
                false,
                "Maximum number of events.",
                json!({
                    "type": "integer",
                    "minimum": 1,
                    "maximum": limits::EVENTS_LIMIT_MAX,
                    "default": limits::EVENTS_LIMIT_DEFAULT
                }),
            ),
            param(
                "wait_ms",
                false,
                "Wait this long when nothing is new.",
                json!({ "type": "integer", "minimum": 0, "maximum": limits::EVENTS_WAIT_MS_MAX }),
            ),
            param(
                "follow",
                false,
                "Stream new events; limit and wait_ms are ignored.",
                json!({ "type": "boolean", "default": false }),
            ),
        ]),
        result: json!({ "oneOf": [
                object(&["events", "next_since", "acked_seq", "oldest_seq", "latest_seq"]),
                object(&["subscribed", "replayed"])
            ] }),
        errors: AUTH_ERRORS,
    }
}

fn ack_spec() -> Spec {
    Spec {
        name: collab_method::ACK,
        summary: "Acknowledge processed events",
        description: "Moves the server-side cursor forward. It never moves backwards.",
        params: authed(vec![param(
            "seq",
            true,
            "Highest processed seq.",
            json!({ "type": "integer", "minimum": 0 }),
        )]),
        result: object(&["acked_seq"]),
        errors: AUTH_ERRORS,
    }
}

fn mailbox_specs() -> Vec<Spec> {
    vec![
        send_spec(),
        read_spec(),
        inbox_post_spec(),
        events_spec(),
        ack_spec(),
    ]
}

pub(crate) fn collab_method_schemas() -> Vec<Value> {
    [registry_specs(), task_specs(), mailbox_specs()]
        .into_iter()
        .flatten()
        .map(method_schema)
        .collect()
}

fn method_schema(spec: Spec) -> Value {
    let errors: Vec<Value> = spec
        .errors
        .iter()
        .map(|name| json!({ "$ref": format!("#/components/errors/{name}") }))
        .collect();
    json!({
        "name": spec.name,
        "summary": spec.summary,
        "description": spec.description,
        "paramStructure": "by-name",
        "params": spec.params,
        "result": {
            "name": format!("{}Result", spec.name.replace('.', "_")),
            "description": spec.summary,
            "schema": spec.result
        },
        "errors": errors
    })
}

pub(crate) fn collab_error_schemas() -> Map<String, Value> {
    [
        (
            "CallFromSession",
            collab_error::CALL_FROM_SESSION,
            "Collaborator call from inside a Wells session",
        ),
        (
            "NotOwned",
            collab_error::NOT_OWNED,
            "Target is not owned by the collaborator",
        ),
        (
            "UnknownCollaborator",
            collab_error::UNKNOWN_COLLABORATOR,
            "Unknown collaborator",
        ),
        (
            "BadCollaboratorToken",
            collab_error::BAD_TOKEN,
            "Wrong collaborator token",
        ),
        (
            "OutsideRoots",
            collab_error::OUTSIDE_ROOTS,
            "Path is outside the allowed directories",
        ),
        (
            "AgentNotAllowed",
            collab_error::AGENT_NOT_ALLOWED,
            "Agent is not allowed",
        ),
        (
            "InvalidResult",
            collab_error::INVALID_RESULT,
            "Invalid task result",
        ),
        (
            "SessionMismatch",
            collab_error::SESSION_MISMATCH,
            "Caller is not inside the claimed session",
        ),
    ]
    .into_iter()
    .map(|(name, code, message)| (name.to_owned(), json!({ "code": code, "message": message })))
    .collect()
}

pub(crate) fn collab_notification_schema() -> Value {
    json!({
        "name": COLLAB_EVENT_NOTIFICATION,
        "direction": "server-to-client",
        "description": "One CollabEvent streamed after collab.events with follow=true."
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::collab::ALL_COLLAB_METHODS;
    use crate::openrpc_schema;

    #[test]
    fn schema_covers_every_collab_method_and_error() {
        let doc = openrpc_schema();
        let methods: BTreeSet<&str> = doc["methods"]
            .as_array()
            .expect("methods")
            .iter()
            .filter_map(|m| m["name"].as_str())
            .filter(|name| name.starts_with("collab."))
            .collect();
        assert_eq!(methods, BTreeSet::from(ALL_COLLAB_METHODS));
        let codes: BTreeSet<i64> = doc["components"]["errors"]
            .as_object()
            .expect("errors")
            .values()
            .filter_map(|e| e["code"].as_i64())
            .collect();
        assert!((-32017..=-32010).all(|code| codes.contains(&code)));
    }

    #[test]
    fn every_error_reference_resolves() {
        let doc = openrpc_schema();
        for method in collab_method_schemas() {
            for error in method["errors"].as_array().expect("errors") {
                let pointer = error["$ref"].as_str().expect("ref").trim_start_matches('#');
                assert!(doc.pointer(pointer).is_some(), "{pointer}");
            }
        }
    }

    #[test]
    fn collaborator_calls_declare_identity_and_dispatch_takes_no_command() {
        for method in collab_method_schemas() {
            let name = method["name"].as_str().expect("name");
            let params: BTreeSet<&str> = method["params"]
                .as_array()
                .expect("params")
                .iter()
                .filter_map(|p| p["name"].as_str())
                .collect();
            let open = [
                collab_method::REGISTER,
                collab_method::LIST,
                collab_method::INBOX_POST,
                collab_method::RESULT_SUBMIT,
            ]
            .contains(&name);
            assert_eq!(params.contains("token"), !open, "{name}");
            for banned in ["args", "env", "command", "allow_while_blocked", "keys"] {
                assert!(!params.contains(banned), "{name} {banned}");
            }
        }
    }
}
