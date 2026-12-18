use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::permissions::Permissions;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const MAX_ITEMS: usize = 100;
const MAX_LABEL_CHARS: usize = 200;
const MAX_DETAIL_CHARS: usize = 500;
const MAX_ITEM_ID_CHARS: usize = 64;
const MAX_TITLE_CHARS: usize = 64;
const MAX_LOG_CHARS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemStatus {
    Ok,
    Warn,
    Error,
    Busy,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelItem {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelUpdate {
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub items: Vec<PanelItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    Panel(PanelUpdate),
    Heartbeat,
    Pong(u64),
    Log { level: String, message: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PongBody {
    seq: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogBody {
    #[serde(default = "default_level")]
    level: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyBody {}

fn default_level() -> String {
    "info".to_owned()
}

pub fn parse_inbound(line: &[u8], panels: &[String]) -> Result<Inbound, String> {
    if line.len() > MAX_LINE_BYTES {
        return Err(format!("message longer than {MAX_LINE_BYTES} bytes"));
    }
    let value: Value =
        serde_json::from_slice(line).map_err(|err| format!("malformed JSON: {err}"))?;
    let Value::Object(mut object) = value else {
        return Err("message must be a JSON object".to_owned());
    };
    let kind = match object.remove("type") {
        Some(Value::String(kind)) => kind,
        _ => return Err("message needs a string `type`".to_owned()),
    };
    match kind.as_str() {
        "panel" => {
            let update: PanelUpdate = body(object)?;
            validate_update(&update, panels)?;
            Ok(Inbound::Panel(update))
        }
        "heartbeat" => body::<EmptyBody>(object).map(|_| Inbound::Heartbeat),
        "pong" => body::<PongBody>(object).map(|pong| Inbound::Pong(pong.seq)),
        "log" => {
            let log: LogBody = body(object)?;
            check_text("log message", &log.message, MAX_LOG_CHARS, true)?;
            check_text("log level", &log.level, 16, false)?;
            Ok(Inbound::Log {
                level: log.level,
                message: log.message,
            })
        }
        other => Err(format!("unknown message type `{other}`")),
    }
}

fn body<T: serde::de::DeserializeOwned>(object: Map<String, Value>) -> Result<T, String> {
    serde_json::from_value(Value::Object(object)).map_err(|err| format!("invalid message: {err}"))
}

fn check_text(field: &str, value: &str, max: usize, allow_newline: bool) -> Result<(), String> {
    if value.chars().count() > max {
        return Err(format!("{field} is longer than {max} characters"));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !(allow_newline && (c == '\n' || c == '\t')))
    {
        return Err(format!("{field} contains control characters"));
    }
    Ok(())
}

fn validate_update(update: &PanelUpdate, panels: &[String]) -> Result<(), String> {
    if !panels.iter().any(|p| p == &update.panel) {
        return Err(format!(
            "panel `{}` is not declared in the manifest",
            update.panel
        ));
    }
    if let Some(title) = &update.title {
        check_text("title", title, MAX_TITLE_CHARS, false)?;
    }
    if let Some(message) = &update.message {
        check_text("message", message, MAX_DETAIL_CHARS, false)?;
    }
    if update.items.len() > MAX_ITEMS {
        return Err(format!("panel update has more than {MAX_ITEMS} items"));
    }
    for item in &update.items {
        if item.id.is_empty() {
            return Err("item id must not be empty".to_owned());
        }
        check_text("item id", &item.id, MAX_ITEM_ID_CHARS, false)?;
        check_text("item label", &item.label, MAX_LABEL_CHARS, false)?;
        if let Some(detail) = &item.detail {
            check_text("item detail", detail, MAX_DETAIL_CHARS, false)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outbound {
    Hello {
        extension: String,
        granted: Permissions,
    },
    Invoke {
        action: String,
        panel: Option<String>,
        item: Option<String>,
    },
    State {
        scope: String,
        data: Value,
    },
    Ping {
        seq: u64,
    },
    Shutdown,
}

#[must_use]
pub fn encode_outbound(message: &Outbound) -> String {
    let value = match message {
        Outbound::Hello { extension, granted } => json!({
            "type": "hello",
            "protocol": PROTOCOL_VERSION,
            "extension": extension,
            "granted": granted,
        }),
        Outbound::Invoke {
            action,
            panel,
            item,
        } => json!({"type": "invoke", "action": action, "panel": panel, "item": item}),
        Outbound::State { scope, data } => json!({"type": "state", "scope": scope, "data": data}),
        Outbound::Ping { seq } => json!({"type": "ping", "seq": seq}),
        Outbound::Shutdown => json!({"type": "shutdown"}),
    };
    let mut line = value.to_string();
    line.push('\n');
    line
}

#[derive(Debug, Clone)]
pub struct RateLimiter {
    capacity: f64,
    per_second: f64,
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    #[must_use]
    pub fn new(capacity: u32, per_second: u32, now: Instant) -> Self {
        Self {
            capacity: f64::from(capacity),
            per_second: f64::from(per_second),
            tokens: f64::from(capacity),
            last: now,
        }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.per_second).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}
