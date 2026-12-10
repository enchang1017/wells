//! JSON-RPC 2.0 envelope types and single-line NDJSON framing codec.

use std::fmt;

use serde::de::{self, DeserializeOwned};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::error::{JsonRpcError, ProtocolError};

/// Required `"jsonrpc"` version string for all frames.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC 2.0 request identifier (unsigned integer or string).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    /// Numeric request identifier.
    Number(u64),
    /// String request identifier.
    String(String),
}

impl From<u64> for RequestId {
    fn from(value: u64) -> Self {
        Self::Number(value)
    }
}

impl From<String> for RequestId {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for RequestId {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::String(s) => f.write_str(s),
        }
    }
}

fn deserialize_jsonrpc_version<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let version = String::deserialize(deserializer)?;
    if version != JSONRPC_VERSION {
        return Err(de::Error::custom(format!(
            "unsupported jsonrpc version {:?}, expected {:?}",
            version, JSONRPC_VERSION
        )));
    }
    Ok(version)
}

fn deserialize_non_empty_method<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let method = String::deserialize(deserializer)?;
    if method.trim().is_empty() {
        return Err(de::Error::custom("jsonrpc method must not be empty"));
    }
    Ok(method)
}

/// JSON-RPC 2.0 Request object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonRpcRequest {
    /// Must always equal `"2.0"`.
    #[serde(deserialize_with = "deserialize_jsonrpc_version")]
    pub jsonrpc: String,
    /// Client-chosen request identifier echoed in the response.
    pub id: RequestId,
    /// RPC method name (e.g., `"server.ping"`).
    #[serde(deserialize_with = "deserialize_non_empty_method")]
    pub method: String,
    /// Optional structured parameters object or array.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    /// Creates a new JSON-RPC 2.0 request with optional raw JSON params.
    pub fn new(id: impl Into<RequestId>, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id: id.into(),
            method: method.into(),
            params,
        }
    }

    /// Creates a new JSON-RPC 2.0 request by serializing a typed params struct.
    pub fn typed<P: Serialize>(
        id: impl Into<RequestId>,
        method: impl Into<String>,
        params: &P,
    ) -> Result<Self, ProtocolError> {
        let value = serde_json::to_value(params)?;
        Ok(Self::new(id, method, Some(value)))
    }

    /// Parses `self.params` into a typed parameter struct (defaulting `None` to `{}`).
    pub fn parse_params<P: DeserializeOwned>(&self) -> Result<P, ProtocolError> {
        let value = self
            .params
            .clone()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        serde_json::from_value(value).map_err(|err| ProtocolError::InvalidParams(err.to_string()))
    }
}

/// JSON-RPC 2.0 Response object (mutually exclusive `result` or `error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRpcResponse {
    /// Must always equal `"2.0"`.
    pub jsonrpc: String,
    /// Request identifier, or `None` (`null`) when the request ID could not be determined.
    pub id: Option<RequestId>,
    /// Successful result payload (present iff `error` is `None`).
    pub result: Option<Value>,
    /// Error payload (present iff `result` is `None`).
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    /// Creates a successful JSON-RPC 2.0 response.
    pub fn ok(id: impl Into<RequestId>, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id: Some(id.into()),
            result: Some(result),
            error: None,
        }
    }

    /// Creates a successful JSON-RPC 2.0 response by serializing a typed result struct.
    pub fn typed_ok<R: Serialize>(
        id: impl Into<RequestId>,
        result: &R,
    ) -> Result<Self, ProtocolError> {
        let value = serde_json::to_value(result)?;
        Ok(Self::ok(id, value))
    }

    /// Creates an error JSON-RPC 2.0 response.
    pub fn err(id: Option<RequestId>, error: JsonRpcError) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            result: None,
            error: Some(error),
        }
    }

    /// Returns `true` if this response carries a `result`.
    pub fn is_ok(&self) -> bool {
        self.result.is_some() && self.error.is_none()
    }

    /// Returns `true` if this response carries an `error`.
    pub fn is_err(&self) -> bool {
        self.error.is_some() && self.result.is_none()
    }

    /// Deserializes the `result` field into a typed response struct.
    pub fn parse_result<R: DeserializeOwned>(&self) -> Result<R, ProtocolError> {
        let Some(result) = &self.result else {
            return Err(ProtocolError::InvalidRequest(
                "response does not contain a result payload".to_owned(),
            ));
        };
        serde_json::from_value(result.clone())
            .map_err(|err| ProtocolError::InvalidParams(err.to_string()))
    }
}

impl Serialize for JsonRpcResponse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if self.jsonrpc != JSONRPC_VERSION {
            return Err(serde::ser::Error::custom(format!(
                "invalid jsonrpc version {:?}, expected {:?}",
                self.jsonrpc, JSONRPC_VERSION
            )));
        }
        match (&self.result, &self.error) {
            (Some(result), None) => {
                let mut state = serializer.serialize_struct("JsonRpcResponse", 3)?;
                state.serialize_field("jsonrpc", &self.jsonrpc)?;
                state.serialize_field("id", &self.id)?;
                state.serialize_field("result", result)?;
                state.end()
            }
            (None, Some(error)) => {
                let mut state = serializer.serialize_struct("JsonRpcResponse", 3)?;
                state.serialize_field("jsonrpc", &self.jsonrpc)?;
                state.serialize_field("id", &self.id)?;
                state.serialize_field("error", error)?;
                state.end()
            }
            (Some(_), Some(_)) => Err(serde::ser::Error::custom(
                "jsonrpc response cannot contain both result and error",
            )),
            (None, None) => Err(serde::ser::Error::custom(
                "jsonrpc response must contain either result or error",
            )),
        }
    }
}

/// Deserializes a field that distinguishes absent vs. explicit `null`.
fn deserialize_present_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJsonRpcResponse {
    #[serde(deserialize_with = "deserialize_jsonrpc_version")]
    jsonrpc: String,
    id: Option<RequestId>,
    #[serde(default, deserialize_with = "deserialize_present_value")]
    result: Option<Value>,
    #[serde(default)]
    error: Option<JsonRpcError>,
}

impl<'de> Deserialize<'de> for JsonRpcResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawJsonRpcResponse::deserialize(deserializer)?;
        match (raw.result, raw.error) {
            (Some(result), None) => Ok(Self {
                jsonrpc: raw.jsonrpc,
                id: raw.id,
                result: Some(result),
                error: None,
            }),
            (None, Some(error)) => Ok(Self {
                jsonrpc: raw.jsonrpc,
                id: raw.id,
                result: None,
                error: Some(error),
            }),
            (Some(_), Some(_)) => Err(de::Error::custom(
                "jsonrpc response must not contain both result and error",
            )),
            (None, None) => Err(de::Error::custom(
                "jsonrpc response must contain either result or error",
            )),
        }
    }
}

/// JSON-RPC 2.0 Notification object (no `id` field; expects no response).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonRpcNotification {
    /// Must always equal `"2.0"`.
    #[serde(deserialize_with = "deserialize_jsonrpc_version")]
    pub jsonrpc: String,
    /// Notification method name (e.g., `"session.output"`).
    #[serde(deserialize_with = "deserialize_non_empty_method")]
    pub method: String,
    /// Optional structured parameters object or array.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcNotification {
    /// Creates a new JSON-RPC 2.0 notification.
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            method: method.into(),
            params,
        }
    }

    /// Creates a new JSON-RPC 2.0 notification by serializing a typed params struct.
    pub fn typed<P: Serialize>(
        method: impl Into<String>,
        params: &P,
    ) -> Result<Self, ProtocolError> {
        let value = serde_json::to_value(params)?;
        Ok(Self::new(method, Some(value)))
    }

    /// Parses `self.params` into a typed notification payload struct.
    pub fn parse_params<P: DeserializeOwned>(&self) -> Result<P, ProtocolError> {
        let value = self
            .params
            .clone()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        serde_json::from_value(value).map_err(|err| ProtocolError::InvalidParams(err.to_string()))
    }
}

/// Any valid JSON-RPC 2.0 wire frame transmitted over NDJSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonRpcMessage {
    /// Client-to-server or peer RPC request expecting a response.
    Request(JsonRpcRequest),
    /// Response to an earlier request.
    Response(JsonRpcResponse),
    /// One-way notification (e.g., streaming PTY output or daemon events).
    Notification(JsonRpcNotification),
}

impl JsonRpcMessage {
    /// Encodes this message as a single newline-terminated NDJSON frame.
    pub fn to_ndjson_line(&self) -> Result<String, ProtocolError> {
        encode_ndjson_line(self)
    }

    /// Decodes a single NDJSON line into a validated [`JsonRpcMessage`].
    pub fn from_ndjson_line(line: &str) -> Result<Self, ProtocolError> {
        decode_ndjson_line(line)
    }
}

impl Serialize for JsonRpcMessage {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Request(req) => req.serialize(serializer),
            Self::Response(resp) => resp.serialize(serializer),
            Self::Notification(notif) => notif.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for JsonRpcMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        parse_message_value(value).map_err(de::Error::custom)
    }
}

fn parse_message_value(value: Value) -> Result<JsonRpcMessage, ProtocolError> {
    let Some(obj) = value.as_object() else {
        return Err(ProtocolError::InvalidRequest(
            "jsonrpc message must be a JSON object".to_owned(),
        ));
    };

    match obj.get("jsonrpc").and_then(Value::as_str) {
        Some(JSONRPC_VERSION) => {}
        Some(other) => {
            return Err(ProtocolError::InvalidRequest(format!(
                "unsupported jsonrpc version {other:?}, expected {JSONRPC_VERSION:?}"
            )));
        }
        None => {
            return Err(ProtocolError::InvalidRequest(
                "missing or non-string jsonrpc version field".to_owned(),
            ));
        }
    }

    let has_method = obj.contains_key("method");
    let has_id = obj.contains_key("id");
    let has_result = obj.contains_key("result");
    let has_error = obj.contains_key("error");

    if has_method && has_id {
        if has_result || has_error {
            return Err(ProtocolError::InvalidRequest(
                "jsonrpc request must not contain result or error".to_owned(),
            ));
        }
        let req: JsonRpcRequest = serde_json::from_value(value)
            .map_err(|err| ProtocolError::InvalidRequest(err.to_string()))?;
        Ok(JsonRpcMessage::Request(req))
    } else if has_method {
        if has_result || has_error {
            return Err(ProtocolError::InvalidRequest(
                "jsonrpc notification must not contain result or error".to_owned(),
            ));
        }
        let notif: JsonRpcNotification = serde_json::from_value(value)
            .map_err(|err| ProtocolError::InvalidRequest(err.to_string()))?;
        Ok(JsonRpcMessage::Notification(notif))
    } else if has_id && (has_result || has_error) {
        let resp: JsonRpcResponse = serde_json::from_value(value)
            .map_err(|err| ProtocolError::InvalidRequest(err.to_string()))?;
        Ok(JsonRpcMessage::Response(resp))
    } else {
        Err(ProtocolError::InvalidRequest(
            "object is neither a valid jsonrpc request, response, nor notification".to_owned(),
        ))
    }
}

/// Encodes any serializable JSON-RPC object as a compact single-line NDJSON frame ending with `\n`.
pub fn encode_ndjson_line<T: Serialize>(value: &T) -> Result<String, ProtocolError> {
    let mut encoded = serde_json::to_string(value)?;
    if encoded.contains('\n') || encoded.contains('\r') {
        return Err(ProtocolError::EmbeddedNewline);
    }
    encoded.push('\n');
    Ok(encoded)
}

/// Normalizes and validates one NDJSON frame line (stripping a single trailing `\n` or `\r\n`,
/// rejecting any embedded newline characters, and rejecting empty/whitespace-only frames).
fn strip_and_validate_ndjson_line(line: &str) -> Result<&str, ProtocolError> {
    let stripped = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);

    if stripped.contains('\n') || stripped.contains('\r') {
        return Err(ProtocolError::EmbeddedNewline);
    }

    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return Err(ProtocolError::EmptyFrame);
    }

    Ok(trimmed)
}

/// Decodes a single NDJSON line into a validated [`JsonRpcMessage`].
pub fn decode_ndjson_line(line: &str) -> Result<JsonRpcMessage, ProtocolError> {
    let trimmed = strip_and_validate_ndjson_line(line)?;
    let value: Value = serde_json::from_str(trimmed)?;
    parse_message_value(value)
}

/// Decodes a single NDJSON line into a specific deserializable protocol type.
pub fn decode_ndjson<T: DeserializeOwned>(line: &str) -> Result<T, ProtocolError> {
    let trimmed = strip_and_validate_ndjson_line(line)?;
    let value: Value = serde_json::from_str(trimmed)?;
    serde_json::from_value(value).map_err(|err| ProtocolError::InvalidRequest(err.to_string()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::error::error_code;

    #[test]
    fn request_round_trip_with_number_and_string_ids() {
        let req_num = JsonRpcRequest::new(42_u64, "server.ping", Some(json!({})));
        let line = encode_ndjson_line(&req_num).expect("encode request");
        assert!(line.ends_with('\n'));
        assert!(!line[..line.len() - 1].contains('\n'));
        let decoded = decode_ndjson_line(&line).expect("decode request");
        assert_eq!(decoded, JsonRpcMessage::Request(req_num));

        let req_str = JsonRpcRequest::new("req-abc", "session.list", None);
        let line = encode_ndjson_line(&req_str).expect("encode string id request");
        let decoded = decode_ndjson_line(&line).expect("decode string id request");
        assert_eq!(decoded, JsonRpcMessage::Request(req_str));
    }

    #[test]
    fn response_round_trip_ok_null_and_error() {
        let ok = JsonRpcResponse::ok(1_u64, json!({ "pong": true }));
        assert!(ok.is_ok());
        assert!(!ok.is_err());
        let line = encode_ndjson_line(&ok).expect("encode ok response");
        assert_eq!(
            decode_ndjson_line(&line).expect("decode ok response"),
            JsonRpcMessage::Response(ok)
        );

        let ok_null = JsonRpcResponse::ok(2_u64, Value::Null);
        let line_null = encode_ndjson_line(&ok_null).expect("encode null result response");
        assert!(line_null.contains("\"result\":null"));
        assert_eq!(
            decode_ndjson_line(&line_null).expect("decode null result response"),
            JsonRpcMessage::Response(ok_null)
        );

        let err = JsonRpcResponse::err(None, JsonRpcError::parse_error("bad json"));
        assert!(err.is_err());
        assert!(!err.is_ok());
        let line_err = encode_ndjson_line(&err).expect("encode error response");
        assert!(line_err.contains("\"id\":null"));
        assert_eq!(
            decode_ndjson_line(&line_err).expect("decode error response"),
            JsonRpcMessage::Response(err)
        );
    }

    #[test]
    fn notification_round_trip() {
        let notif = JsonRpcNotification::new("session.output", Some(json!({ "data": [104, 105] })));
        let line = encode_ndjson_line(&notif).expect("encode notification");
        assert!(!line.contains("\"id\""));
        assert_eq!(
            decode_ndjson_line(&line).expect("decode notification"),
            JsonRpcMessage::Notification(notif)
        );
    }

    #[test]
    fn ndjson_handles_crlf_and_surrounding_spaces_and_embedded_escaped_newlines() {
        let req = JsonRpcRequest::new(
            7_u64,
            "session.send",
            Some(json!({ "text": "line1\nline2" })),
        );
        let encoded = encode_ndjson_line(&req).expect("encode with newline inside string");
        assert_eq!(encoded.matches('\n').count(), 1);
        let padded = format!("  {}\r\n", encoded.trim_end_matches('\n'));
        let decoded = decode_ndjson_line(&padded).expect("decode padded crlf line");
        assert_eq!(decoded, JsonRpcMessage::Request(req));
    }

    #[test]
    fn ndjson_rejects_embedded_newlines_and_empty_frames() {
        let two_frames = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"server.ping\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"server.ping\"}\n";
        assert!(matches!(
            decode_ndjson_line(two_frames),
            Err(ProtocolError::EmbeddedNewline)
        ));

        let embedded_cr = "{\"jsonrpc\":\"2.0\",\"id\":1,\r\"method\":\"server.ping\"}\n";
        assert!(matches!(
            decode_ndjson_line(embedded_cr),
            Err(ProtocolError::EmbeddedNewline)
        ));

        assert!(matches!(
            decode_ndjson_line("   \n"),
            Err(ProtocolError::EmptyFrame)
        ));
        assert!(matches!(
            decode_ndjson_line(""),
            Err(ProtocolError::EmptyFrame)
        ));
    }

    #[test]
    fn rejects_malformed_json_and_wrong_or_missing_jsonrpc_version() {
        assert!(matches!(
            decode_ndjson_line("{not valid json}\n"),
            Err(ProtocolError::ParseError(_))
        ));

        let wrong_version = r#"{"jsonrpc":"1.0","id":1,"method":"server.ping"}"#;
        let err = decode_ndjson_line(wrong_version).expect_err("must reject 1.0");
        assert_eq!(err.to_jsonrpc_error().code, error_code::INVALID_REQUEST);

        let missing_version = r#"{"id":1,"method":"server.ping"}"#;
        let err = decode_ndjson_line(missing_version).expect_err("must reject missing jsonrpc");
        assert_eq!(err.to_jsonrpc_error().code, error_code::INVALID_REQUEST);

        let array_frame = r#"[1, 2, 3]"#;
        let err = decode_ndjson_line(array_frame).expect_err("must reject non-object");
        assert_eq!(err.to_jsonrpc_error().code, error_code::INVALID_REQUEST);
    }

    #[test]
    fn rejects_invalid_request_and_response_shapes() {
        // Missing method and result/error
        let missing_method = r#"{"jsonrpc":"2.0","id":1}"#;
        assert!(matches!(
            decode_ndjson_line(missing_method),
            Err(ProtocolError::InvalidRequest(_))
        ));

        // Empty method string
        let empty_method = r#"{"jsonrpc":"2.0","id":1,"method":"   "}"#;
        assert!(matches!(
            decode_ndjson_line(empty_method),
            Err(ProtocolError::InvalidRequest(_))
        ));

        // Response with both result and error
        let both = r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":-32603,"message":"x"}}"#;
        assert!(matches!(
            decode_ndjson_line(both),
            Err(ProtocolError::InvalidRequest(_))
        ));

        // Direct JsonRpcResponse deserialization with neither result nor error
        let neither = r#"{"jsonrpc":"2.0","id":1}"#;
        assert!(serde_json::from_str::<JsonRpcResponse>(neither).is_err());

        // Direct JsonRpcRequest deserialization with null id
        let null_id_req = r#"{"jsonrpc":"2.0","id":null,"method":"server.ping"}"#;
        assert!(serde_json::from_str::<JsonRpcRequest>(null_id_req).is_err());

        // Unknown fields denied on request, response, notification
        let extra_req = r#"{"jsonrpc":"2.0","id":1,"method":"server.ping","extra":123}"#;
        assert!(decode_ndjson_line(extra_req).is_err());
        let extra_notif = r#"{"jsonrpc":"2.0","method":"session.output","extra":true}"#;
        assert!(decode_ndjson_line(extra_notif).is_err());
        let req_with_result = r#"{"jsonrpc":"2.0","id":1,"method":"server.ping","result":{}}"#;
        assert!(decode_ndjson_line(req_with_result).is_err());
    }

    #[test]
    fn message_helpers_and_typed_param_or_result_errors() {
        let req = JsonRpcRequest::new("id-1", "session.get", Some(json!({})));
        let err = req
            .parse_params::<crate::methods::SessionGetParams>()
            .expect_err("missing required target must fail");
        assert_eq!(err.to_jsonrpc_error().code, error_code::INVALID_PARAMS);

        let err_resp = JsonRpcResponse::err(Some(1_u64.into()), JsonRpcError::timeout("timed out"));
        assert!(err_resp.parse_result::<serde_json::Value>().is_err());

        let msg = JsonRpcMessage::Request(req.clone());
        let line = msg.to_ndjson_line().expect("to_ndjson_line");
        assert_eq!(
            JsonRpcMessage::from_ndjson_line(&line).expect("from_ndjson_line"),
            msg
        );
        let typed: JsonRpcRequest = decode_ndjson(&line).expect("decode_ndjson::<JsonRpcRequest>");
        assert_eq!(typed, req);
    }
}
