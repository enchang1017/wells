//! One backend worker per remote machine, with its connection status (ADR-0033).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wells_core::RuntimePaths;

use crate::backend::{AppBackend, BackendCommand, BackendEvent};

use super::link::LinkStatus;
use super::starter::{LinkStarter, default_starter};
use super::tunnel::{RemoteLinkConfig, load_machine};

const UNAVAILABLE_RECHECK: Duration = Duration::from_secs(5);
const REFRESH_INTERVAL: Duration = Duration::from_millis(750);

struct RemoteLink {
    backend: Option<AppBackend>,
    status: LinkStatus,
    checked_at: Instant,
    refreshed_at: Instant,
}

/// Owns remote machine links keyed by lowercase alias.
pub struct RemoteHub {
    local_paths: RuntimePaths,
    wells_bin: PathBuf,
    links: BTreeMap<String, RemoteLink>,
    starter: Arc<dyn LinkStarter>,
}

impl RemoteHub {
    pub fn new(local_paths: RuntimePaths, wells_bin: PathBuf) -> Self {
        Self::with_starter(local_paths, wells_bin, default_starter())
    }

    pub fn with_starter(
        local_paths: RuntimePaths,
        wells_bin: PathBuf,
        starter: Arc<dyn LinkStarter>,
    ) -> Self {
        Self {
            local_paths,
            wells_bin,
            links: BTreeMap::new(),
            starter,
        }
    }

    /// Starts links for `aliases` that are not running yet and stops links no Space uses.
    pub fn reconcile<'a>(&mut self, aliases: impl IntoIterator<Item = &'a str>) {
        let wanted: Vec<String> = aliases
            .into_iter()
            .map(|a| a.trim().to_ascii_lowercase())
            .filter(|a| !a.is_empty())
            .collect();
        self.links.retain(|alias, _| wanted.contains(alias));
        for alias in wanted {
            self.ensure(&alias);
        }
    }

    fn ensure(&mut self, alias: &str) {
        let recheck = self.links.get(alias).is_some_and(|link| {
            link.backend.is_none() && link.checked_at.elapsed() >= UNAVAILABLE_RECHECK
        });
        if self.links.contains_key(alias) && !recheck {
            return;
        }
        let now = Instant::now();
        let started = load_machine(&self.local_paths, alias).and_then(|machine| {
            let remote =
                RemoteLinkConfig::new(machine, self.local_paths.clone(), self.wells_bin.clone());
            self.starter.start(remote)
        });
        let link = match started {
            Ok(backend) => RemoteLink {
                backend: Some(backend),
                status: LinkStatus::default(),
                checked_at: now,
                refreshed_at: now,
            },
            Err(error) => RemoteLink {
                backend: None,
                status: LinkStatus::unavailable(&error),
                checked_at: now,
                refreshed_at: now,
            },
        };
        self.links.insert(alias.to_owned(), link);
    }

    pub fn aliases(&self) -> Vec<String> {
        self.links.keys().cloned().collect()
    }

    pub fn status(&self, alias: &str) -> Option<&LinkStatus> {
        self.links
            .get(&alias.trim().to_ascii_lowercase())
            .map(|link| &link.status)
    }

    pub fn statuses(&self) -> impl Iterator<Item = (&str, &LinkStatus)> {
        self.links
            .iter()
            .map(|(alias, link)| (alias.as_str(), &link.status))
    }

    /// Sends a command to `alias`; returns an error message when the link cannot take it.
    pub fn send(&self, alias: &str, cmd: BackendCommand) -> Result<(), String> {
        let link = self
            .links
            .get(&alias.trim().to_ascii_lowercase())
            .ok_or_else(|| format!("Machine `{alias}` is not connected to any Space."))?;
        let backend = link
            .backend
            .as_ref()
            .ok_or_else(|| link.status.detail(alias))?;
        if backend.send(cmd) {
            Ok(())
        } else {
            Err(format!("Link to {alias} stopped"))
        }
    }

    /// Asks connected links for a fresh session list at a bounded rate.
    pub fn refresh_due(&mut self) {
        for link in self.links.values_mut() {
            if link.status.is_connected() && link.refreshed_at.elapsed() >= REFRESH_INTERVAL {
                if let Some(backend) = &link.backend {
                    backend.send(BackendCommand::Refresh);
                }
                link.refreshed_at = Instant::now();
            }
        }
    }

    /// Drains pending events of every link, updating statuses, tagged by alias.
    pub fn drain(&mut self) -> Vec<(String, BackendEvent)> {
        let mut out = Vec::new();
        for (alias, link) in &mut self.links {
            let Some(backend) = &link.backend else {
                continue;
            };
            while let Some(event) = backend.try_recv() {
                link.status = next_status(&link.status, &event);
                out.push((alias.clone(), event));
            }
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn set_status_for_test(&mut self, alias: &str, status: LinkStatus) {
        let now = Instant::now();
        self.links.insert(
            alias.to_owned(),
            RemoteLink {
                backend: None,
                status,
                checked_at: now,
                refreshed_at: now,
            },
        );
    }
}

/// Status transition caused by one backend event.
pub fn next_status(current: &LinkStatus, event: &BackendEvent) -> LinkStatus {
    match event {
        BackendEvent::Connected(true) => current.on_connected(),
        BackendEvent::Connected(false) => current.on_connection_lost(),
        BackendEvent::LinkFailed(error) => current.on_failure(error),
        _ => current.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_events_drive_link_status() {
        let start = LinkStatus::default();
        let failed = next_status(&start, &BackendEvent::LinkFailed("refused".to_owned()));
        assert_eq!(failed.last_error(), Some("refused"));
        let up = next_status(&failed, &BackendEvent::Connected(true));
        assert!(up.is_connected());
        let down = next_status(&up, &BackendEvent::Connected(false));
        assert_eq!(down.state_name(), "disconnected");
        let same = next_status(&down, &BackendEvent::Banner("x".to_owned()));
        assert_eq!(same, down);
    }

    #[test]
    fn unknown_alias_is_unavailable_and_rejects_commands() {
        let dir = std::env::temp_dir().join(format!("wells-f44-hub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = RuntimePaths {
            socket_path: dir.join("d.sock"),
            pid_path: dir.join("daemon.pid"),
            state_dir: dir.join("state"),
            log_dir: dir.join("log"),
        };
        let mut hub = RemoteHub::new(paths, PathBuf::from("wells"));
        hub.reconcile(["Ghost"]);
        let status = hub.status("ghost").cloned().unwrap();
        assert_eq!(status.state_name(), "unavailable");
        assert!(
            status
                .last_error()
                .unwrap()
                .contains("Unknown machine `ghost`")
        );
        let err = hub.send("ghost", BackendCommand::Refresh).unwrap_err();
        assert!(err.contains("Unknown machine"));
        assert!(hub.send("other", BackendCommand::Refresh).is_err());
        hub.reconcile(std::iter::empty());
        assert!(hub.status("ghost").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
