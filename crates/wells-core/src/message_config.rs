use std::path::Path;
use std::time::Duration;

use toml::{Table, Value};

use crate::delivery::{DEFAULT_DELIVERY_QUIET_MS, DEFAULT_DELIVERY_TIMEOUT_MS};

pub const CONFIG_FILE: &str = "config.toml";
pub const DRAFT_WAIT_KEY: &str = "draft_wait_secs";
pub const DEFAULT_DRAFT_WAIT_SECS: u64 = 60;
pub const TIMEOUT_SLACK: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryConfig {
    pub draft_wait: Duration,
}

impl Default for DeliveryConfig {
    fn default() -> Self {
        Self {
            draft_wait: Duration::from_secs(DEFAULT_DRAFT_WAIT_SECS),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLoad {
    pub config: DeliveryConfig,
    pub warning: Option<String>,
}

pub fn parse_delivery_config(raw: &str) -> ConfigLoad {
    let table = match raw.parse::<Table>() {
        Ok(table) => table,
        Err(err) => {
            let detail = err.to_string();
            let first = detail.lines().next().unwrap_or("invalid TOML").to_owned();
            return ConfigLoad {
                config: DeliveryConfig::default(),
                warning: Some(format!("{CONFIG_FILE} is not valid TOML ({first})")),
            };
        }
    };
    match table.get(DRAFT_WAIT_KEY) {
        None => ConfigLoad {
            config: DeliveryConfig::default(),
            warning: None,
        },
        Some(value) => draft_wait_from_value(value),
    }
}

fn draft_wait_from_value(value: &Value) -> ConfigLoad {
    let secs = match value {
        Value::Integer(n) => Some((*n).max(0) as u64),
        Value::Float(f) if f.is_finite() => Some(f.max(0.0).round() as u64),
        _ => None,
    };
    match secs {
        Some(secs) => ConfigLoad {
            config: DeliveryConfig {
                draft_wait: Duration::from_secs(secs),
            },
            warning: None,
        },
        None => ConfigLoad {
            config: DeliveryConfig::default(),
            warning: Some(format!(
                "{DRAFT_WAIT_KEY} must be a number of seconds, found {}",
                value.type_str()
            )),
        },
    }
}

pub fn load_delivery_config(state_dir: Option<&Path>) -> DeliveryConfig {
    let Some(dir) = state_dir else {
        return DeliveryConfig::default();
    };
    let path = dir.join(CONFIG_FILE);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DeliveryConfig::default();
        }
        Err(err) => {
            eprintln!(
                "wells: cannot read {}: {err}; using defaults",
                path.display()
            );
            return DeliveryConfig::default();
        }
    };
    let load = parse_delivery_config(&raw);
    if let Some(warning) = load.warning {
        eprintln!("wells: {warning}; using defaults");
    }
    load.config
}

pub fn effective_hold_window(quiet_ms: Option<u64>, config: &DeliveryConfig) -> Duration {
    match quiet_ms {
        Some(ms) => Duration::from_millis(ms),
        None => Duration::from_millis(DEFAULT_DELIVERY_QUIET_MS).max(config.draft_wait),
    }
}

pub fn effective_wait_timeout(timeout_ms: Option<u64>, hold: Duration) -> Duration {
    match timeout_ms {
        Some(ms) => Duration::from_millis(ms),
        None => Duration::from_millis(DEFAULT_DELIVERY_TIMEOUT_MS).max(hold + TIMEOUT_SLACK),
    }
}
