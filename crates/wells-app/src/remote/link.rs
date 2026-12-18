//! Connection status of one daemon link and the reconnect delay schedule (ADR-0033).

use std::time::Duration;

use wells_core::ReconnectBackoff;

pub const REMOTE_BACKOFF_INITIAL: Duration = Duration::from_millis(250);
pub const REMOTE_BACKOFF_MAX: Duration = Duration::from_secs(10);
const REMOTE_BACKOFF_MULTIPLIER: u32 = 2;
const MAX_ERROR_CHARS: usize = 240;

/// User-visible connection state of a machine link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkStatus {
    Connecting {
        attempt: u32,
        last_error: Option<String>,
    },
    Connected,
    Disconnected {
        attempt: u32,
        last_error: Option<String>,
    },
    Unavailable {
        error: String,
    },
}

impl Default for LinkStatus {
    fn default() -> Self {
        Self::Connecting {
            attempt: 0,
            last_error: None,
        }
    }
}

impl LinkStatus {
    pub fn on_connected(&self) -> Self {
        Self::Connected
    }

    pub fn on_connection_lost(&self) -> Self {
        Self::Disconnected {
            attempt: 0,
            last_error: Some(
                self.last_error()
                    .map(str::to_owned)
                    .unwrap_or_else(|| "connection lost".to_owned()),
            ),
        }
    }

    pub fn on_failure(&self, error: &str) -> Self {
        let error = Some(clip_error(error));
        match self {
            Self::Connecting { attempt, .. } if !self.ever_failed() => Self::Connecting {
                attempt: attempt + 1,
                last_error: error,
            },
            Self::Connecting { attempt, .. } | Self::Disconnected { attempt, .. } => {
                Self::Disconnected {
                    attempt: attempt + 1,
                    last_error: error,
                }
            }
            Self::Connected => Self::Disconnected {
                attempt: 1,
                last_error: error,
            },
            Self::Unavailable { .. } => self.clone(),
        }
    }

    pub fn unavailable(error: &str) -> Self {
        Self::Unavailable {
            error: clip_error(error),
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    pub fn accepts_input(&self) -> bool {
        self.is_connected()
    }

    pub fn last_error(&self) -> Option<&str> {
        match self {
            Self::Connecting { last_error, .. } | Self::Disconnected { last_error, .. } => {
                last_error.as_deref()
            }
            Self::Connected => None,
            Self::Unavailable { error } => Some(error),
        }
    }

    pub fn state_name(&self) -> &'static str {
        match self {
            Self::Connecting { .. } => "connecting",
            Self::Connected => "connected",
            Self::Disconnected { .. } => "disconnected",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Connecting { .. } => "Connecting…".to_owned(),
            Self::Connected => "Connected".to_owned(),
            Self::Disconnected { attempt, .. } if *attempt > 0 => {
                format!("Disconnected — retrying (attempt {attempt})")
            }
            Self::Disconnected { .. } => "Disconnected — reconnecting".to_owned(),
            Self::Unavailable { .. } => "Unavailable".to_owned(),
        }
    }

    pub fn detail(&self, alias: &str) -> String {
        match self.last_error() {
            Some(error) => format!("{alias}: {} · {error}", self.label()),
            None => format!("{alias}: {}", self.label()),
        }
    }

    fn ever_failed(&self) -> bool {
        matches!(
            self,
            Self::Connecting {
                last_error: Some(_),
                ..
            }
        )
    }
}

fn clip_error(error: &str) -> String {
    let flat = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= MAX_ERROR_CHARS {
        return flat;
    }
    let clipped: String = flat.chars().take(MAX_ERROR_CHARS).collect();
    format!("{clipped}…")
}

/// Delay between reconnect attempts: fixed for the local daemon, exponential for remotes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryDelay {
    Fixed(Duration),
    Backoff(ReconnectBackoff),
}

impl RetryDelay {
    pub fn remote() -> Self {
        Self::Backoff(ReconnectBackoff::new(
            REMOTE_BACKOFF_INITIAL,
            REMOTE_BACKOFF_MAX,
            REMOTE_BACKOFF_MULTIPLIER,
        ))
    }

    pub fn next_delay(&mut self) -> Duration {
        match self {
            Self::Fixed(delay) => *delay,
            Self::Backoff(backoff) => backoff.next_delay(),
        }
    }

    pub fn reset(&mut self) {
        if let Self::Backoff(backoff) = self {
            backoff.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_failure_keeps_connecting_then_reports_disconnected() {
        let start = LinkStatus::default();
        assert_eq!(start.state_name(), "connecting");
        let first = start.on_failure("tunnel unavailable");
        assert_eq!(first.state_name(), "connecting");
        assert_eq!(first.last_error(), Some("tunnel unavailable"));
        let second = first.on_failure("still down");
        assert_eq!(
            second,
            LinkStatus::Disconnected {
                attempt: 2,
                last_error: Some("still down".to_owned())
            }
        );
        assert!(!second.accepts_input());
    }

    #[test]
    fn connected_link_accepts_input_and_loss_keeps_last_error() {
        let connected = LinkStatus::default().on_failure("boom").on_connected();
        assert!(connected.accepts_input());
        assert_eq!(connected.last_error(), None);
        let lost = connected.on_connection_lost();
        assert_eq!(lost.state_name(), "disconnected");
        assert_eq!(lost.last_error(), Some("connection lost"));
        let failed = lost.on_failure("ssh exited");
        assert_eq!(failed.last_error(), Some("ssh exited"));
        assert_eq!(failed.label(), "Disconnected — retrying (attempt 1)");
    }

    #[test]
    fn unavailable_is_terminal_for_failures() {
        let status = LinkStatus::unavailable("machine \"x\" not found");
        assert_eq!(status.on_failure("again"), status);
        assert!(!status.accepts_input());
        assert!(status.detail("x").contains("not found"));
    }

    #[test]
    fn errors_are_flattened_and_clipped() {
        let long = "e\n".repeat(400);
        let status = LinkStatus::default().on_failure(&long);
        let error = status.last_error().unwrap();
        assert!(!error.contains('\n'));
        assert!(error.chars().count() <= MAX_ERROR_CHARS + 1);
    }

    #[test]
    fn remote_retry_backs_off_exponentially_and_resets() {
        let mut retry = RetryDelay::remote();
        assert_eq!(retry.next_delay(), Duration::from_millis(250));
        assert_eq!(retry.next_delay(), Duration::from_millis(500));
        assert_eq!(retry.next_delay(), Duration::from_millis(1000));
        for _ in 0..10 {
            retry.next_delay();
        }
        assert_eq!(retry.next_delay(), REMOTE_BACKOFF_MAX);
        retry.reset();
        assert_eq!(retry.next_delay(), Duration::from_millis(250));
    }

    #[test]
    fn local_retry_is_fixed() {
        let mut retry = RetryDelay::Fixed(Duration::from_millis(200));
        retry.next_delay();
        retry.reset();
        assert_eq!(retry.next_delay(), Duration::from_millis(200));
    }
}
