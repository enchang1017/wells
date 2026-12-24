use toml::{Table, Value};

use super::paths::{MigrateEnv, read_optional};
use super::plan::{Group, ItemStatus, PlanItem};

const CONFIG_FILE: &str = "config.toml";

pub(super) fn plan(env: &MigrateEnv) -> Vec<PlanItem> {
    let path = env.herdr.core_dir.join(CONFIG_FILE);
    let source = path.display().to_string();
    match read_optional(&path) {
        Ok(None) => Vec::new(),
        Ok(Some(raw)) => plan_from_str(&raw, &source),
        Err(err) => vec![unsupported(&source, CONFIG_FILE, err)],
    }
}

pub(super) fn plan_from_str(raw: &str, source: &str) -> Vec<PlanItem> {
    let table = match raw.parse::<Table>() {
        Ok(table) => table,
        Err(err) => {
            let detail = err.to_string();
            let first = detail.lines().next().unwrap_or("invalid TOML");
            return vec![unsupported(
                source,
                CONFIG_FILE,
                format!("could not parse config.toml ({first}); nothing from it is imported"),
            )];
        }
    };
    table
        .iter()
        .map(|(key, value)| map_key(key, value, source))
        .collect()
}

fn map_key(key: &str, value: &Value, source: &str) -> PlanItem {
    let item_key = format!("config.toml:{key}");
    let (status, reason) = match (key, value) {
        ("notes", Value::Boolean(true)) => (
            ItemStatus::AlreadyPresent,
            "Wells notifies parent agents by default (draft-safe)".to_owned(),
        ),
        ("notes", Value::Boolean(false)) => (
            ItemStatus::Unsupported,
            "Wells has no global switch; turn notes off per parent with `wells parent-notify <t> --off`"
                .to_owned(),
        ),
        ("notes_quiet", _) => (
            ItemStatus::Unsupported,
            "Wells waits for a fixed 1.5 s quiet pause, then holds while you have a draft (`draft_wait_secs`)".to_owned(),
        ),
        ("draft_wait", _) => (
            ItemStatus::Unsupported,
            "not imported; set `draft_wait_secs` in the Wells state folder's config.toml (default 60)"
                .to_owned(),
        ),
        ("shell", _) => (
            ItemStatus::Unsupported,
            "Wells starts your login $SHELL; run another one with `wells run -- <shell>`".to_owned(),
        ),
        ("restore_screen", _) => (
            ItemStatus::Unsupported,
            "Wells keeps a preserved terminal's scrollback instead; start it with `wells run --preserve`"
                .to_owned(),
        ),
        ("wait_timeout", _) => (
            ItemStatus::Unsupported,
            "no global setting; pass `wells wait <t> --timeout <seconds>`".to_owned(),
        ),
        ("worktrees", _) => (
            ItemStatus::Unsupported,
            "Wells has no worktree directory setting".to_owned(),
        ),
        ("notes", other) => (
            ItemStatus::Unsupported,
            format!("expected true or false, found {}", other.type_str()),
        ),
        _ => (
            ItemStatus::Unsupported,
            "unknown herdr-core setting; Wells has no equivalent".to_owned(),
        ),
    };
    PlanItem::new(Group::Settings, item_key, source).status(status, reason)
}

fn unsupported(source: &str, key: &str, reason: impl Into<String>) -> PlanItem {
    PlanItem::new(Group::Settings, key, source).status(ItemStatus::Unsupported, reason)
}
