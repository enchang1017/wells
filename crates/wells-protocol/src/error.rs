//! Protocol error types and JSON-RPC 2.0 standard & domain error codes.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Standard JSON-RPC 2.0 and `wells` domain error codes.
pub mod error_code {
    /// Invalid JSON was received by the server.
    pub const PARSE_ERROR: i32 = -32700;
    /// The JSON sent is not a valid Request object.
    pub const INVALID_REQUEST: i32 = -32600;
    /// The method does not exist or is not available.
    pub const METHOD_NOT_FOUND: i32 = -32601;
    /// Invalid method parameter(s).
    pub const INVALID_PARAMS: i32 = -32602;
    /// Internal JSON-RPC error.
    pub const INTERNAL_ERROR: i32 = -32603;

    /// Target session could not be found.
    pub const SESSION_NOT_FOUND: i32 = -32001;
    /// Active session with the requested name already exists.
    pub const DUPLICATE_SESSION_NAME: i32 = -32002;
    /// Operation requires a live session, but the session has already exited.
    pub const SESSION_ALREADY_EXITED: i32 = -32003;
    /// Invalid session or agent state for the requested operation.
    pub const INVALID_STATE: i32 = -32004;
    /// Operation timed out before the expected condition was satisfied.
    pub const TIMEOUT: i32 = -32005;
    /// Target prefix matched multiple sessions.
    pub const AMBIGUOUS_TARGET: i32 = -32006;
    /// Shared layout update was based on a stale revision.
    pub const LAYOUT_CONFLICT: i32 = -32007;
}

/// JSON-RPC 2.0 error object returned inside an error [`crate::JsonRpcResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    /// Numeric error code (standard JSON-RPC 2.0 or `-32001`..`-32006` domain code).
    pub code: i32,
    /// Short human-readable description of the error.
    pub message: String,
    /// Optional structured metadata about the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcError {
    /// Creates a new JSON-RPC error without extra data.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Creates a new JSON-RPC error with structured data attached.
    pub fn with_data(code: i32, message: impl Into<String>, data: Value) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(data),
        }
    }

    /// `-32700` Parse error.
    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(error_code::PARSE_ERROR, message)
    }

    /// `-32600` Invalid Request.
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_REQUEST, message)
    }

    /// `-32601` Method not found.
    pub fn method_not_found(method: impl AsRef<str>) -> Self {
        Self::new(
            error_code::METHOD_NOT_FOUND,
            format!("method not found: {}", method.as_ref()),
        )
    }

    /// `-32602` Invalid params.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_PARAMS, message)
    }

    /// `-32603` Internal error.
    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new(error_code::INTERNAL_ERROR, message)
    }

    /// `-32001` Session not found.
    pub fn session_not_found(target: impl AsRef<str>) -> Self {
        Self::new(
            error_code::SESSION_NOT_FOUND,
            format!("session not found: {}", target.as_ref()),
        )
    }

    /// `-32002` Duplicate session name.
    pub fn duplicate_session_name(name: impl AsRef<str>) -> Self {
        Self::new(
            error_code::DUPLICATE_SESSION_NAME,
            format!("duplicate session name: {}", name.as_ref()),
        )
    }

    /// `-32003` Session already exited.
    pub fn session_already_exited(target: impl AsRef<str>) -> Self {
        Self::new(
            error_code::SESSION_ALREADY_EXITED,
            format!("session already exited: {}", target.as_ref()),
        )
    }

    /// `-32004` Invalid state.
    pub fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_STATE, message)
    }

    /// `-32005` Timeout.
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(error_code::TIMEOUT, message)
    }

    /// `-32006` Ambiguous target.
    pub fn ambiguous_target(target: impl AsRef<str>, matches: Vec<String>) -> Self {
        let message = if matches.is_empty() {
            format!("ambiguous session target: {}", target.as_ref())
        } else {
            format!(
                "ambiguous session target: {} (matches: {})",
                target.as_ref(),
                matches.join(", ")
            )
        };
        Self::with_data(
            error_code::AMBIGUOUS_TARGET,
            message,
            serde_json::json!({ "matches": matches }),
        )
    }
}

impl JsonRpcError {
    /// `-32007` Layout conflict carrying the daemon's current `revision` and `document`.
    pub fn layout_conflict(revision: u64, document: Option<Value>) -> Self {
        Self::with_data(
            error_code::LAYOUT_CONFLICT,
            format!("layout revision conflict: current revision is {revision}"),
            serde_json::json!({ "revision": revision, "document": document }),
        )
    }
}

/// Errors produced while encoding, decoding, or validating wire protocol frames.
#[derive(Debug, Error)]
pub enum ProtocolError {
    /// Input NDJSON line was empty or whitespace-only.
    #[error("empty NDJSON frame")]
    EmptyFrame,

    /// Input or encoded NDJSON frame contained an embedded newline (`\n` or `\r`).
    #[error("NDJSON frame contains embedded newline")]
    EmbeddedNewline,

    /// Payload was not valid JSON.
    #[error("JSON parse error: {0}")]
    ParseError(#[from] serde_json::Error),

    /// JSON was syntactically valid, but did not conform to JSON-RPC 2.0 framing rules.
    #[error("invalid JSON-RPC 2.0 request/message: {0}")]
    InvalidRequest(String),

    /// Method parameters failed typed deserialization.
    #[error("invalid JSON-RPC params: {0}")]
    InvalidParams(String),
}

impl ProtocolError {
    /// Converts a wire-level protocol error into the corresponding [`JsonRpcError`].
    pub fn to_jsonrpc_error(&self) -> JsonRpcError {
        match self {
            Self::EmptyFrame | Self::EmbeddedNewline | Self::ParseError(_) => {
                JsonRpcError::parse_error(self.to_string())
            }
            Self::InvalidRequest(msg) => JsonRpcError::invalid_request(msg.clone()),
            Self::InvalidParams(msg) => JsonRpcError::invalid_params(msg.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_and_domain_error_codes_round_trip() {
        let cases = [
            (
                JsonRpcError::parse_error("bad json"),
                error_code::PARSE_ERROR,
            ),
            (
                JsonRpcError::invalid_request("bad version"),
                error_code::INVALID_REQUEST,
            ),
            (
                JsonRpcError::method_not_found("foo.bar"),
                error_code::METHOD_NOT_FOUND,
            ),
            (
                JsonRpcError::invalid_params("missing target"),
                error_code::INVALID_PARAMS,
            ),
            (
                JsonRpcError::internal_error("boom"),
                error_code::INTERNAL_ERROR,
            ),
            (
                JsonRpcError::session_not_found("worker-1"),
                error_code::SESSION_NOT_FOUND,
            ),
            (
                JsonRpcError::duplicate_session_name("worker-1"),
                error_code::DUPLICATE_SESSION_NAME,
            ),
            (
                JsonRpcError::session_already_exited("worker-1"),
                error_code::SESSION_ALREADY_EXITED,
            ),
            (
                JsonRpcError::invalid_state("cannot remove running session"),
                error_code::INVALID_STATE,
            ),
            (
                JsonRpcError::timeout("wait exceeded 1000ms"),
                error_code::TIMEOUT,
            ),
            (
                JsonRpcError::ambiguous_target("ab", vec!["ab12".into(), "ab34".into()]),
                error_code::AMBIGUOUS_TARGET,
            ),
            (
                JsonRpcError::layout_conflict(3, Some(serde_json::json!({ "spaces": [] }))),
                error_code::LAYOUT_CONFLICT,
            ),
        ];

        for (err, expected_code) in cases {
            assert_eq!(err.code, expected_code);
            let encoded = serde_json::to_string(&err).expect("serialize JsonRpcError");
            let decoded: JsonRpcError =
                serde_json::from_str(&encoded).expect("deserialize JsonRpcError");
            assert_eq!(decoded, err);
        }
    }

    #[test]
    fn protocol_error_maps_to_expected_jsonrpc_code() {
        assert_eq!(
            ProtocolError::EmptyFrame.to_jsonrpc_error().code,
            error_code::PARSE_ERROR
        );
        assert_eq!(
            ProtocolError::EmbeddedNewline.to_jsonrpc_error().code,
            error_code::PARSE_ERROR
        );
        assert_eq!(
            ProtocolError::InvalidRequest("wrong jsonrpc".into())
                .to_jsonrpc_error()
                .code,
            error_code::INVALID_REQUEST
        );
        assert_eq!(
            ProtocolError::InvalidParams("bad field".into())
                .to_jsonrpc_error()
                .code,
            error_code::INVALID_PARAMS
        );
    }
}
