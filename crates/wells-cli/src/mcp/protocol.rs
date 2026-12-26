use serde_json::{Value, json};
use wells_protocol::{
    JsonRpcError, JsonRpcMessage, JsonRpcResponse, ProtocolError, RequestId, decode_ndjson_line,
};

pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2024-11-05"];

pub const INSTRUCTIONS: &str = "Wells runs coding agents in persistent terminals. \
These tools only see tasks owned by this collaborator. \
This server cannot wake Hermes: events are returned only when a tool is called inside an active turn.";

#[derive(Debug, PartialEq)]
pub enum Inbound {
    Request {
        id: RequestId,
        method: String,
        params: Value,
    },
    Cancel(RequestId),
    Ignored,
    Rejected(JsonRpcResponse),
}

pub fn parse_line(line: &str) -> Inbound {
    if line.trim().is_empty() {
        return Inbound::Ignored;
    }
    match decode_ndjson_line(line) {
        Ok(JsonRpcMessage::Request(request)) => Inbound::Request {
            id: request.id,
            method: request.method,
            params: request.params.unwrap_or_else(|| json!({})),
        },
        Ok(JsonRpcMessage::Notification(note)) if note.method == "notifications/cancelled" => {
            cancelled_id(note.params.as_ref()).map_or(Inbound::Ignored, Inbound::Cancel)
        }
        Ok(JsonRpcMessage::Notification(_) | JsonRpcMessage::Response(_)) => Inbound::Ignored,
        Err(err) => Inbound::Rejected(reject(line, &err)),
    }
}

fn cancelled_id(params: Option<&Value>) -> Option<RequestId> {
    serde_json::from_value(params?.get("requestId")?.clone()).ok()
}

fn reject(line: &str, err: &ProtocolError) -> JsonRpcResponse {
    let id = serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|value| value.get("id").cloned())
        .and_then(|id| serde_json::from_value(id).ok());
    JsonRpcResponse::err(id, err.to_jsonrpc_error())
}

pub fn oversized_line(limit: usize) -> JsonRpcResponse {
    JsonRpcResponse::err(
        None,
        JsonRpcError::invalid_request(format!("message exceeds {limit} bytes")),
    )
}

pub fn negotiate_version(requested: &str) -> &'static str {
    SUPPORTED_PROTOCOL_VERSIONS
        .into_iter()
        .find(|version| *version == requested)
        .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0])
}

pub fn initialize_result(params: &Value) -> Result<Value, JsonRpcError> {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| JsonRpcError::invalid_params("protocolVersion must be a string"))?;
    Ok(json!({
        "protocolVersion": negotiate_version(requested),
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "wells", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_protocol::error_code;

    fn rejected(line: &str) -> (Option<RequestId>, i32) {
        match parse_line(line) {
            Inbound::Rejected(response) => {
                (response.id, response.error.expect("rejection error").code)
            }
            other => panic!("expected rejection, got {other:?}"),
        }
    }

    #[test]
    fn supported_versions_are_echoed() {
        for version in SUPPORTED_PROTOCOL_VERSIONS {
            assert_eq!(negotiate_version(version), version);
        }
    }

    #[test]
    fn unsupported_versions_get_our_latest() {
        for version in ["2025-03-26", "2026-07-28", "1900-01-01", "", "latest"] {
            assert_eq!(negotiate_version(version), "2025-11-25");
        }
    }

    #[test]
    fn initialize_declares_only_tools() {
        let result = initialize_result(&json!({ "protocolVersion": "2025-06-18" }))
            .expect("initialize result");
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert_eq!(
            result["capabilities"],
            json!({ "tools": { "listChanged": false } })
        );
        assert!(
            result["instructions"]
                .as_str()
                .expect("instructions")
                .contains("cannot wake Hermes")
        );
    }

    #[test]
    fn initialize_requires_a_string_version() {
        for params in [json!({}), json!({ "protocolVersion": 1 }), json!([])] {
            let err = initialize_result(&params).expect_err("must reject");
            assert_eq!(err.code, error_code::INVALID_PARAMS);
        }
    }

    #[test]
    fn requests_keep_number_and_string_ids() {
        let expected = |id| Inbound::Request {
            id,
            method: "ping".to_owned(),
            params: json!({}),
        };
        assert_eq!(
            parse_line(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#),
            expected(RequestId::Number(7))
        );
        assert_eq!(
            parse_line("{\"jsonrpc\":\"2.0\",\"id\":\"a\",\"method\":\"ping\"}\r\n"),
            expected(RequestId::from("a"))
        );
    }

    #[test]
    fn notifications_responses_and_blank_lines_are_ignored() {
        for line in [
            "",
            "  \n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"wells_close"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":null}}"#,
        ] {
            assert_eq!(parse_line(line), Inbound::Ignored, "{line}");
        }
    }

    #[test]
    fn cancellation_carries_the_request_id() {
        assert_eq!(
            parse_line(
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3,"reason":"x"}}"#
            ),
            Inbound::Cancel(RequestId::Number(3))
        );
    }

    #[test]
    fn malformed_frames_are_rejected_with_the_right_code() {
        assert_eq!(rejected("{nope"), (None, error_code::PARSE_ERROR));
        assert_eq!(
            rejected(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#),
            (None, error_code::INVALID_REQUEST)
        );
        assert_eq!(
            rejected(r#"{"jsonrpc":"1.0","id":4,"method":"ping"}"#),
            (Some(RequestId::Number(4)), error_code::INVALID_REQUEST)
        );
        assert_eq!(
            rejected(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#),
            (None, error_code::INVALID_REQUEST)
        );
    }
}
