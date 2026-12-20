//! Human-readable rendering for `wells desktop` (F41, ADR-0031).

use std::fmt::Write as _;

use serde_json::Value;
use wells_protocol::desktop::{
    DesktopActionsResult, DesktopDiagnostic, DesktopDiagnosticsResult, DesktopRunActionResult,
    DesktopSelection, DesktopSessionRef, DesktopWindowInfo,
};

pub(crate) fn windows(list: &[DesktopWindowInfo]) -> String {
    let mut out = format!(
        "{:<14} {:<7} {:<11} {:<20} {:<20} TITLE\n",
        "WINDOW", "FOCUSED", "SIZE", "SPACE", "TAB"
    );
    for w in list {
        let _ = writeln!(
            out,
            "{:<14} {:<7} {:<11} {:<20} {:<20} {}",
            format!("{}:{}", w.pid, w.id),
            if w.focused { "yes" } else { "no" },
            format!("{}x{}", w.bounds.width.round(), w.bounds.height.round()),
            truncate(&w.active_space, 20),
            truncate(&w.active_tab, 20),
            w.title
        );
    }
    out
}

pub(crate) fn selection(s: &DesktopSelection) -> String {
    let mut out = String::new();
    let surface = match &s.surface_team {
        Some(team) => format!("{} ({team})", s.surface),
        None => s.surface.clone(),
    };
    let _ = writeln!(out, "window     {}", s.window);
    let _ = writeln!(out, "surface    {surface}");
    let _ = writeln!(
        out,
        "space      {} [{}] ({}/{}){}",
        s.space.name,
        s.space.id,
        s.space.index + 1,
        s.space.count,
        s.space
            .machine
            .as_deref()
            .map(|m| format!(" @{m}"))
            .unwrap_or_default()
    );
    let pin = if s.tab.pinned { ", pinned" } else { "" };
    let _ = writeln!(
        out,
        "tab        {} ({}/{}{pin})",
        s.tab.title,
        s.tab.index + 1,
        s.tab.count
    );
    let zoom = if s.zoomed { ", zoomed" } else { "" };
    let _ = writeln!(
        out,
        "pane       {} ({} in tab{zoom})",
        s.focused_pane, s.pane_count
    );
    let session = s
        .session
        .as_ref()
        .map_or_else(|| "none".to_owned(), session_line);
    let _ = writeln!(out, "session    {session}");
    let overlays = if s.overlays.is_empty() {
        "none".to_owned()
    } else {
        s.overlays.join(", ")
    };
    let _ = writeln!(out, "overlays   {overlays}");
    let _ = writeln!(
        out,
        "panels     sidebar={} inspector={}",
        on_off(s.sidebar_visible),
        on_off(s.inspector_open)
    );
    if let Some(layout) = &s.layout {
        let _ = writeln!(out, "layout     {layout}");
    }
    if let Some(unread) = s.inbox_unread {
        let _ = writeln!(out, "inbox      {unread} unread");
    }
    if let Some(devtools) = &s.devtools {
        let _ = writeln!(out, "devtools   {devtools}");
    }
    if let Some(branch) = &s.git_branch {
        let _ = writeln!(out, "branch     {branch}");
    }
    if let Some(review) = &s.review {
        let _ = writeln!(out, "review     {review}");
    }
    if let Some(issue) = &s.issue {
        let _ = writeln!(out, "issue      {issue}");
    }
    let _ = writeln!(
        out,
        "daemon     {}",
        if s.daemon_connected {
            "connected"
        } else {
            "disconnected"
        }
    );
    for link in &s.machines {
        let error = link
            .last_error
            .as_deref()
            .map(|e| format!(" — {e}"))
            .unwrap_or_default();
        let _ = writeln!(out, "machine    {} {}{error}", link.alias, link.state);
    }
    out
}

pub(crate) fn actions(result: &DesktopActionsResult, only_available: bool) -> String {
    let mut out = format!(
        "{:<26} {:<10} {:<16} {:<5} TITLE\n",
        "ACTION", "CONTEXT", "SHORTCUT", "READY"
    );
    for action in result
        .actions
        .iter()
        .filter(|a| a.available || !only_available)
    {
        let params: Vec<String> = action
            .params
            .iter()
            .map(|p| format!("{}{}={}", p.name, if p.required { "" } else { "?" }, p.kind))
            .collect();
        let mut title = action.title.clone();
        if !params.is_empty() {
            let _ = write!(title, " [{}]", params.join(" "));
        }
        if let Some(reason) = &action.unavailable_reason {
            let _ = write!(title, " — {reason}");
        }
        let _ = writeln!(
            out,
            "{:<26} {:<10} {:<16} {:<5} {title}",
            action.id,
            action.context,
            action.shortcut.as_deref().unwrap_or("-"),
            if action.available { "yes" } else { "no" },
        );
    }
    out
}

pub(crate) fn run_result(result: &DesktopRunActionResult) -> String {
    let s = &result.selection;
    let mut out = format!(
        "ran {} · space {} · tab {} ({}/{}) · {} pane(s)\n",
        result.action_id,
        s.space.name,
        s.tab.title,
        s.tab.index + 1,
        s.tab.count,
        s.pane_count
    );
    if let Some(banner) = &result.status_banner {
        let _ = writeln!(out, "status: {banner}");
    }
    out
}

pub(crate) fn screenshot(value: &Value) -> String {
    let redaction = if value["redacted"].as_bool() == Some(true) {
        format!(", {} region(s) redacted", value["redacted_regions"])
    } else {
        String::new()
    };
    format!(
        "saved {} ({}x{} px, window {}{redaction})\n",
        value["path"].as_str().unwrap_or("?"),
        value["width"],
        value["height"],
        value["window"]
    )
}

pub(crate) fn local_diagnostics(local: &Value) -> String {
    let mut out = String::new();
    let exists = if local["daemon_socket_exists"].as_bool() == Some(true) {
        "present"
    } else {
        "missing"
    };
    let _ = writeln!(
        out,
        "daemon socket   {} ({exists})",
        local["daemon_socket"].as_str().unwrap_or("?")
    );
    match local["desktop_endpoints"].as_array() {
        Some(list) if list.is_empty() => {
            let _ = writeln!(out, "desktop sockets none");
        }
        Some(list) => {
            for endpoint in list {
                let state = if endpoint["alive"].as_bool() == Some(true) {
                    "live"
                } else {
                    "stale"
                };
                let _ = writeln!(
                    out,
                    "desktop socket  pid {} {state} {}",
                    endpoint["pid"],
                    endpoint["path"].as_str().unwrap_or("?")
                );
            }
        }
        None => {
            let _ = writeln!(
                out,
                "desktop sockets unreadable: {}",
                local["desktop_endpoints"]
            );
        }
    }
    out
}

fn diagnostic_line(out: &mut String, d: &DesktopDiagnostic) {
    let _ = writeln!(out, "  [{:<7}] {:<15} {}", d.severity, d.source, d.message);
}

pub(crate) fn diagnose(local: &Value, app: &DesktopDiagnosticsResult) -> String {
    let mut out = local_diagnostics(local);
    let _ = writeln!(
        out,
        "app             pid {} {} window {} daemon {}",
        app.pid,
        app.app_version,
        app.window,
        if app.daemon_connected {
            "connected"
        } else {
            "disconnected"
        }
    );
    let _ = writeln!(out, "current:");
    if app.current.is_empty() {
        let _ = writeln!(out, "  no problems detected");
    }
    for d in &app.current {
        diagnostic_line(&mut out, d);
    }
    let _ = writeln!(out, "recent:");
    if app.recent.is_empty() {
        let _ = writeln!(out, "  none");
    }
    for d in &app.recent {
        diagnostic_line(&mut out, d);
    }
    out
}

fn session_line(session: &DesktopSessionRef) -> String {
    let name = session
        .name
        .as_deref()
        .map(|n| format!(" ({n})"))
        .unwrap_or_default();
    let machine = session
        .machine
        .as_deref()
        .map(|m| format!("{m}:"))
        .unwrap_or_default();
    format!(
        "{machine}{} {}{name} [{}]{}",
        session.address.as_deref().unwrap_or("-"),
        session.id,
        session.state.as_deref().unwrap_or("unknown"),
        if session.attached { "" } else { " detached" }
    )
}

fn on_off(value: bool) -> &'static str {
    if value { "on" } else { "off" }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}
