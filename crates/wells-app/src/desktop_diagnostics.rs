//! Bounded log of recent UI status/error messages for `wells desktop diagnose` (F41, ADR-0031).

use std::collections::VecDeque;

use wells_protocol::desktop::DesktopDiagnostic;

/// Maximum number of recent entries kept per window.
pub const MAX_RECENT_DIAGNOSTICS: usize = 50;

const ERROR_MARKERS: [&str; 8] = [
    "error",
    "fail",
    "unavailable",
    "cannot",
    "can't",
    "refused",
    "not found",
    "invalid",
];
const WARNING_MARKERS: [&str; 4] = ["warning", "mismatch", "different build", "offline"];

/// Classifies a free-form UI message as `error`, `warning` or `info`.
pub fn classify_message(message: &str) -> &'static str {
    let lower = message.to_lowercase();
    if ERROR_MARKERS.iter().any(|marker| lower.contains(marker)) {
        "error"
    } else if WARNING_MARKERS.iter().any(|marker| lower.contains(marker)) {
        "warning"
    } else {
        "info"
    }
}

/// Builds a diagnostic entry with an explicit severity.
pub fn diagnostic(
    source: &str,
    severity: &str,
    message: &str,
    at_ms: Option<u64>,
) -> DesktopDiagnostic {
    DesktopDiagnostic {
        source: source.to_owned(),
        severity: severity.to_owned(),
        message: message.to_owned(),
        at_ms,
    }
}

/// Records each distinct status banner the UI shows, newest last.
#[derive(Debug, Default, Clone)]
pub struct DiagnosticLog {
    recent: VecDeque<DesktopDiagnostic>,
    last_banner: Option<String>,
}

impl DiagnosticLog {
    /// Records `banner` if it differs from the last observed banner; returns whether it did.
    pub fn observe_banner(&mut self, banner: Option<&str>, now_ms: u64) -> bool {
        if banner == self.last_banner.as_deref() {
            return false;
        }
        self.last_banner = banner.map(str::to_owned);
        let Some(message) = banner else {
            return false;
        };
        self.push(diagnostic(
            "status",
            classify_message(message),
            message,
            Some(now_ms),
        ));
        true
    }

    /// Appends an entry, evicting the oldest beyond [`MAX_RECENT_DIAGNOSTICS`].
    pub fn push(&mut self, entry: DesktopDiagnostic) {
        if self.recent.len() == MAX_RECENT_DIAGNOSTICS {
            self.recent.pop_front();
        }
        self.recent.push_back(entry);
    }

    pub fn recent(&self) -> Vec<DesktopDiagnostic> {
        self.recent.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_detects_errors_warnings_and_info() {
        assert_eq!(classify_message("Spawn failed: no such file"), "error");
        assert_eq!(
            classify_message("Shared layout unavailable: refused"),
            "error"
        );
        assert_eq!(classify_message("Daemon is a different build"), "warning");
        assert_eq!(classify_message("Created space api"), "info");
    }

    #[test]
    fn observe_banner_dedupes_and_records_changes() {
        let mut log = DiagnosticLog::default();
        assert!(log.observe_banner(Some("Refreshing"), 1));
        assert!(!log.observe_banner(Some("Refreshing"), 2));
        assert!(!log.observe_banner(None, 3));
        assert!(log.observe_banner(Some("Refreshing"), 4));
        assert!(log.observe_banner(Some("Spawn failed"), 5));
        let recent = log.recent();
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[2].severity, "error");
        assert_eq!(recent[2].at_ms, Some(5));
    }

    #[test]
    fn log_is_bounded() {
        let mut log = DiagnosticLog::default();
        for i in 0..(MAX_RECENT_DIAGNOSTICS + 5) {
            log.observe_banner(Some(&format!("message {i}")), i as u64);
        }
        let recent = log.recent();
        assert_eq!(recent.len(), MAX_RECENT_DIAGNOSTICS);
        assert_eq!(recent[0].message, "message 5");
    }
}
