//! Desktop control endpoint DTOs shared by `wells-app` and `wells desktop` (F41, ADR-0031).

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::JsonRpcError;

/// Version of the desktop control protocol announced by `desktop.ping`.
pub const DESKTOP_PROTOCOL_VERSION: u32 = 1;

/// Method names served by the desktop control endpoint.
pub mod desktop_method {
    pub const PING: &str = "desktop.ping";
    pub const WINDOWS: &str = "desktop.windows";
    pub const STATE: &str = "desktop.state";
    pub const ACTIONS: &str = "desktop.actions";
    pub const RUN_ACTION: &str = "desktop.run_action";
    pub const CAPTURE: &str = "desktop.capture";
    pub const DIAGNOSTICS: &str = "desktop.diagnostics";
}

/// Every desktop control method in canonical order.
pub const ALL_DESKTOP_METHODS: [&str; 7] = [
    desktop_method::PING,
    desktop_method::WINDOWS,
    desktop_method::STATE,
    desktop_method::ACTIONS,
    desktop_method::RUN_ACTION,
    desktop_method::CAPTURE,
    desktop_method::DIAGNOSTICS,
];

/// Domain error codes returned by the desktop control endpoint.
pub mod desktop_error_code {
    pub const NO_WINDOW: i32 = -32020;
    pub const WINDOW_NOT_FOUND: i32 = -32021;
    pub const UNKNOWN_ACTION: i32 = -32022;
    pub const ACTION_UNAVAILABLE: i32 = -32023;
    pub const INVALID_ACTION_PARAMS: i32 = -32024;
    pub const WINDOW_UNRESPONSIVE: i32 = -32025;
    pub const ACTION_FAILED: i32 = -32026;
}

/// Parameters that only select a window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopTargetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

/// Parameters of `desktop.run_action`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopRunActionParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    pub action_id: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
}

/// Parameters of `desktop.capture`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopCaptureParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    #[serde(default)]
    pub redact: bool,
}

/// A parsed desktop request routed to one window (or the whole process).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopCall {
    Ping,
    Windows,
    State,
    Actions,
    RunAction(DesktopRunActionParams),
    Capture(DesktopCaptureParams),
    Diagnostics,
}

impl DesktopCall {
    /// Parses a method name and optional params into a call and its target window.
    pub fn parse(method: &str, params: Option<Value>) -> Result<(Option<u64>, Self), JsonRpcError> {
        match method {
            desktop_method::PING => Ok((target(params)?, Self::Ping)),
            desktop_method::WINDOWS => Ok((target(params)?, Self::Windows)),
            desktop_method::STATE => Ok((target(params)?, Self::State)),
            desktop_method::ACTIONS => Ok((target(params)?, Self::Actions)),
            desktop_method::DIAGNOSTICS => Ok((target(params)?, Self::Diagnostics)),
            desktop_method::RUN_ACTION => {
                let parsed: DesktopRunActionParams = typed(params)?;
                if parsed.action_id.trim().is_empty() {
                    return Err(JsonRpcError::invalid_params("action_id must not be empty"));
                }
                Ok((parsed.window, Self::RunAction(parsed)))
            }
            desktop_method::CAPTURE => {
                let parsed: DesktopCaptureParams = typed(params)?;
                Ok((parsed.window, Self::Capture(parsed)))
            }
            other => Err(JsonRpcError::method_not_found(other)),
        }
    }

    /// Returns the wire method name for this call.
    pub fn method(&self) -> &'static str {
        match self {
            Self::Ping => desktop_method::PING,
            Self::Windows => desktop_method::WINDOWS,
            Self::State => desktop_method::STATE,
            Self::Actions => desktop_method::ACTIONS,
            Self::RunAction(_) => desktop_method::RUN_ACTION,
            Self::Capture(_) => desktop_method::CAPTURE,
            Self::Diagnostics => desktop_method::DIAGNOSTICS,
        }
    }
}

fn typed<P: DeserializeOwned>(params: Option<Value>) -> Result<P, JsonRpcError> {
    let value = params.unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    serde_json::from_value(value).map_err(|err| JsonRpcError::invalid_params(err.to_string()))
}

fn target(params: Option<Value>) -> Result<Option<u64>, JsonRpcError> {
    typed::<DesktopTargetParams>(params).map(|parsed| parsed.window)
}

/// Rectangle in logical (point) coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct DesktopRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Result of `desktop.ping`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPingResult {
    pub pid: u32,
    pub app_version: String,
    pub protocol_version: u32,
    pub window_count: usize,
}

/// One open desktop window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopWindowInfo {
    pub id: u64,
    #[serde(default)]
    pub pid: u32,
    pub title: String,
    pub bounds: DesktopRect,
    pub scale_factor: f32,
    pub focused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_window_number: Option<u64>,
    pub active_space: String,
    pub active_tab: String,
}

/// Result of `desktop.windows`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopWindowsResult {
    pub pid: u32,
    pub app_version: String,
    pub windows: Vec<DesktopWindowInfo>,
}

/// Active Space reference inside [`DesktopSelection`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopSpaceRef {
    pub id: String,
    pub name: String,
    pub index: usize,
    pub count: usize,
    /// Remote machine alias of the Space (`None` = local daemon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// Connection status of one remote machine used by a Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopMachineLink {
    pub alias: String,
    /// `connecting`, `connected`, `disconnected` or `unavailable`.
    pub state: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Active tab reference inside [`DesktopSelection`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopTabRef {
    pub id: u64,
    pub title: String,
    pub index: usize,
    pub count: usize,
    pub pinned: bool,
}

/// Session bound to the focused pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopSessionRef {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub attached: bool,
    /// Remote machine running the session (`None` = local daemon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// Current selection state of one window (`desktop.state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopSelection {
    pub window: u64,
    pub surface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_team: Option<String>,
    pub space: DesktopSpaceRef,
    pub tab: DesktopTabRef,
    pub focused_pane: u64,
    pub pane_count: usize,
    pub zoomed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<DesktopSessionRef>,
    pub sidebar_visible: bool,
    pub inspector_open: bool,
    /// Name of the active layout profile (F47).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    /// Unread notifications in the window's inbox panel (F49).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_unread: Option<usize>,
    /// Dev Tools sources, e.g. `kubernetes=ready docker=off ports=ready context=dev` (F57).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devtools: Option<String>,
    /// Branch with ahead/behind of the git panel's repository, e.g. `main ↑2 ↓1` (F56).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    /// Pull/merge request and CI summary, or why it is unavailable (F56).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    /// Jira issue linked through the focused folder's branch, e.g. `AB-1 · Fix login · In Progress` (F58).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    pub overlays: Vec<String>,
    pub daemon_connected: bool,
    /// Remote machine links used by Spaces of this window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<DesktopMachineLink>,
}

/// Parameter metadata of a registered action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopActionParam {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub required: bool,
}

/// One registered action and whether it can run right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopActionInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub context: String,
    pub params: Vec<DesktopActionParam>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// Result of `desktop.actions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopActionsResult {
    pub window: u64,
    pub actions: Vec<DesktopActionInfo>,
}

/// Result of `desktop.run_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopRunActionResult {
    pub action_id: String,
    pub window: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_banner: Option<String>,
    pub selection: DesktopSelection,
}

/// A window region that must be masked when redaction is requested.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopRedactRegion {
    pub kind: String,
    pub rect: DesktopRect,
}

/// Result of `desktop.capture`: what the CLI needs to take and redact a screenshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopCaptureResult {
    pub window: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_window_number: Option<u64>,
    pub bounds: DesktopRect,
    pub scale_factor: f32,
    pub redact_regions: Vec<DesktopRedactRegion>,
}

/// One diagnostic entry (current warning or recent UI error).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopDiagnostic {
    pub source: String,
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
}

/// Result of `desktop.diagnostics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopDiagnosticsResult {
    pub window: u64,
    pub pid: u32,
    pub app_version: String,
    pub daemon_connected: bool,
    pub daemon_socket: String,
    pub current: Vec<DesktopDiagnostic>,
    pub recent: Vec<DesktopDiagnostic>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::error::error_code;

    #[test]
    fn parse_routes_every_method_and_target_window() {
        for method in ALL_DESKTOP_METHODS {
            let params = if method == desktop_method::RUN_ACTION {
                json!({"window": 7, "action_id": "pane.split_right"})
            } else {
                json!({"window": 7})
            };
            let (window, call) = DesktopCall::parse(method, Some(params)).expect(method);
            assert_eq!(window, Some(7));
            assert_eq!(call.method(), method);
        }
        let (window, call) = DesktopCall::parse(desktop_method::STATE, None).expect("state");
        assert_eq!((window, call), (None, DesktopCall::State));
    }

    #[test]
    fn parse_rejects_unknown_method_fields_and_empty_action() {
        let err = DesktopCall::parse("desktop.nope", None).expect_err("unknown");
        assert_eq!(err.code, error_code::METHOD_NOT_FOUND);
        let err = DesktopCall::parse(desktop_method::STATE, Some(json!({"windw": 1})))
            .expect_err("typo field");
        assert_eq!(err.code, error_code::INVALID_PARAMS);
        let err = DesktopCall::parse(desktop_method::RUN_ACTION, Some(json!({"action_id": " "})))
            .expect_err("empty action");
        assert_eq!(err.code, error_code::INVALID_PARAMS);
        let err = DesktopCall::parse(desktop_method::RUN_ACTION, None).expect_err("missing");
        assert_eq!(err.code, error_code::INVALID_PARAMS);
    }

    #[test]
    fn run_action_params_round_trip_with_string_params() {
        let (_, call) = DesktopCall::parse(
            desktop_method::RUN_ACTION,
            Some(json!({"action_id": "space.new", "params": {"name": "api"}})),
        )
        .expect("parse");
        let DesktopCall::RunAction(params) = call else {
            panic!("expected run action");
        };
        assert_eq!(params.params.get("name").map(String::as_str), Some("api"));
        let encoded = serde_json::to_value(&params).expect("encode");
        assert_eq!(
            encoded,
            json!({"action_id": "space.new", "params": {"name": "api"}})
        );
    }

    #[test]
    fn capture_defaults_to_unredacted() {
        let (_, call) = DesktopCall::parse(desktop_method::CAPTURE, None).expect("parse");
        assert_eq!(call, DesktopCall::Capture(DesktopCaptureParams::default()));
    }
}
