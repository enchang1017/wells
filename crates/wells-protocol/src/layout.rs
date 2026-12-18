//! Shared workspace layout document DTOs for `layout.get`, `layout.update`, and `layout.watch`.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::JsonRpcError;
use crate::error::error_code;
use crate::methods::method;

/// Default long-poll timeout for `layout.watch` when `timeout_ms` is omitted.
pub const DEFAULT_LAYOUT_WATCH_TIMEOUT_MS: u64 = 25_000;

/// Upper bound accepted for `layout.watch` `timeout_ms`.
pub const MAX_LAYOUT_WATCH_TIMEOUT_MS: u64 = 60_000;

/// Parameters for `layout.get`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutGetParams {}

/// Result for `layout.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutGetResult {
    /// Monotonic revision; `0` means no document has been stored yet.
    pub revision: u64,
    /// Opaque client-defined layout document, absent until the first update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<Value>,
}

/// Parameters for `layout.update`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutUpdateParams {
    /// Revision the caller's document was derived from.
    pub base_revision: u64,
    /// Complete replacement layout document (must be a JSON object).
    pub document: Value,
}

/// Result for `layout.update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutUpdateResult {
    /// Revision assigned to the stored document.
    pub revision: u64,
}

/// Parameters for `layout.watch`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutWatchParams {
    /// Return as soon as the stored revision differs from this value.
    pub since_revision: u64,
    /// Maximum wait in milliseconds before returning `changed = false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Result for `layout.watch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutWatchResult {
    /// Current stored revision.
    pub revision: u64,
    /// `true` when `revision != since_revision`.
    pub changed: bool,
}

/// Structured payload carried in the `data` field of a `-32007` layout conflict error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutConflictData {
    /// Current stored revision.
    pub revision: u64,
    /// Current stored document.
    #[serde(default)]
    pub document: Option<Value>,
}

impl LayoutConflictData {
    /// Extracts conflict data from a JSON-RPC error, or `None` for any other error.
    pub fn from_error(err: &JsonRpcError) -> Option<Self> {
        if err.code != error_code::LAYOUT_CONFLICT {
            return None;
        }
        serde_json::from_value(err.data.clone()?).ok()
    }
}

pub(crate) fn layout_method_schemas() -> Vec<Value> {
    vec![
        get_method_schema(),
        update_method_schema(),
        watch_method_schema(),
    ]
}

fn get_method_schema() -> Value {
    json!({
        "name": method::LAYOUT_GET,
        "summary": "Read the shared workspace layout",
        "description": "Returns the daemon-hosted shared layout document (spaces, tabs, split trees) and its revision. Revision 0 means no document has been stored yet.",
        "paramStructure": "by-name",
        "params": [],
        "result": {
            "name": "layoutGetResult",
            "description": "Current revision and opaque layout document.",
            "schema": layout_snapshot_schema()
        },
        "errors": [{ "$ref": "#/components/errors/InvalidParams" }]
    })
}

fn update_method_schema() -> Value {
    json!({
        "name": method::LAYOUT_UPDATE,
        "summary": "Replace the shared workspace layout",
        "description": "Stores a new layout document when base_revision equals the current revision (optimistic concurrency) and persists it atomically. A stale base returns LayoutConflict with the current revision and document.",
        "paramStructure": "by-name",
        "params": [
            { "name": "base_revision", "required": true, "description": "Revision the document was derived from.", "schema": { "type": "integer", "minimum": 0 } },
            { "name": "document", "required": true, "description": "Complete replacement layout document.", "schema": { "type": "object" } }
        ],
        "result": {
            "name": "layoutUpdateResult",
            "description": "Revision assigned to the stored document.",
            "schema": { "type": "object", "required": ["revision"], "properties": { "revision": { "type": "integer", "minimum": 1 } } }
        },
        "errors": [
            { "$ref": "#/components/errors/InvalidParams" },
            { "$ref": "#/components/errors/LayoutConflict" },
            { "$ref": "#/components/errors/InternalError" }
        ]
    })
}

fn watch_method_schema() -> Value {
    json!({
        "name": method::LAYOUT_WATCH,
        "summary": "Wait for a shared layout change",
        "description": "Long-polls until the stored revision differs from since_revision or timeout_ms elapses.",
        "paramStructure": "by-name",
        "params": [
            { "name": "since_revision", "required": true, "description": "Last revision the caller has seen.", "schema": { "type": "integer", "minimum": 0 } },
            { "name": "timeout_ms", "required": false, "description": "Maximum wait in milliseconds (default 25000, max 60000).", "schema": { "type": "integer", "minimum": 0 } }
        ],
        "result": {
            "name": "layoutWatchResult",
            "description": "Current revision and whether it changed.",
            "schema": { "type": "object", "required": ["revision", "changed"], "properties": { "revision": { "type": "integer", "minimum": 0 }, "changed": { "type": "boolean" } } }
        },
        "errors": [{ "$ref": "#/components/errors/InvalidParams" }]
    })
}

pub(crate) fn layout_conflict_error_schema() -> Value {
    json!({ "code": error_code::LAYOUT_CONFLICT, "message": "Layout revision conflict" })
}

fn layout_snapshot_schema() -> Value {
    json!({
        "type": "object",
        "required": ["revision"],
        "properties": {
            "revision": { "type": "integer", "minimum": 0 },
            "document": { "type": "object" }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_data_round_trips_through_jsonrpc_error() {
        let doc = json!({ "schema_version": 1, "spaces": [] });
        let err = JsonRpcError::layout_conflict(7, Some(doc.clone()));
        let data = LayoutConflictData::from_error(&err).expect("conflict data");
        assert_eq!(data.revision, 7);
        assert_eq!(data.document, Some(doc));
    }

    #[test]
    fn conflict_data_rejects_other_error_codes() {
        let err = JsonRpcError::invalid_params("nope");
        assert!(LayoutConflictData::from_error(&err).is_none());
        let mut bare = JsonRpcError::layout_conflict(1, None);
        bare.data = None;
        assert!(LayoutConflictData::from_error(&bare).is_none());
    }

    #[test]
    fn openrpc_schema_lists_layout_methods_and_conflict_error() {
        let doc = crate::schema::openrpc_schema();
        let methods = doc["methods"].as_array().expect("methods");
        for name in [
            method::LAYOUT_GET,
            method::LAYOUT_UPDATE,
            method::LAYOUT_WATCH,
        ] {
            assert!(
                methods.iter().any(|m| m["name"].as_str() == Some(name)),
                "missing {name}"
            );
        }
        assert_eq!(
            doc["components"]["errors"]["LayoutConflict"]["code"].as_i64(),
            Some(i64::from(error_code::LAYOUT_CONFLICT))
        );
    }

    #[test]
    fn watch_params_default_timeout_is_omitted_on_the_wire() {
        let params = LayoutWatchParams {
            since_revision: 3,
            timeout_ms: None,
        };
        let encoded = serde_json::to_value(params).expect("encode");
        assert_eq!(encoded, json!({ "since_revision": 3 }));
        let empty: LayoutGetResult =
            serde_json::from_value(json!({ "revision": 0 })).expect("decode empty");
        assert!(empty.document.is_none());
    }
}
