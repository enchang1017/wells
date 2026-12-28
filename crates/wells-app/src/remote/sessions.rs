//! Per-machine session lists for remote daemons, never merged into the local list.

use std::collections::BTreeMap;

use wells_protocol::{DaemonEvent, ProcessState, SessionInfo};

use super::scope::{MachineScope, SessionKey};

/// Sessions reported by each connected remote daemon, keyed by machine alias.
#[derive(Debug, Clone, Default)]
pub struct RemoteSessions {
    machines: BTreeMap<String, Vec<SessionInfo>>,
}

impl RemoteSessions {
    pub fn replace(&mut self, alias: &str, sessions: Vec<SessionInfo>) {
        self.machines.insert(normalize(alias), sessions);
    }

    pub fn sessions(&self, alias: &str) -> &[SessionInfo] {
        self.machines
            .get(&normalize(alias))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn get(&self, key: &SessionKey) -> Option<&SessionInfo> {
        let alias = key.scope.alias()?;
        self.sessions(alias)
            .iter()
            .find(|session| session.id.as_str() == key.id)
    }

    /// Resolves an id, unique id prefix, name or address on one machine only.
    pub fn lookup(&self, alias: &str, target: &str) -> Option<&SessionInfo> {
        let sessions = self.sessions(alias);
        let target = target.trim();
        if target.is_empty() {
            return None;
        }
        let exact = sessions.iter().find(|s| {
            s.id.as_str() == target
                || s.name.as_deref() == Some(target)
                || s.address
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(target))
        });
        exact.or_else(|| {
            let mut prefixed = sessions
                .iter()
                .filter(|s| s.id.as_str().starts_with(target));
            let first = prefixed.next()?;
            prefixed.next().is_none().then_some(first)
        })
    }

    pub fn upsert(&mut self, alias: &str, session: SessionInfo) {
        let list = self.machines.entry(normalize(alias)).or_default();
        match list.iter_mut().find(|s| s.id == session.id) {
            Some(existing) => *existing = session,
            None => list.push(session),
        }
    }

    pub fn remove(&mut self, key: &SessionKey) {
        if let Some(list) = key.scope.alias().and_then(|a| self.machines.get_mut(a)) {
            list.retain(|s| s.id.as_str() != key.id);
        }
    }

    /// Applies a live daemon event; returns the key of a removed session.
    pub fn apply_event(&mut self, alias: &str, event: &DaemonEvent) -> Option<SessionKey> {
        match event {
            DaemonEvent::SessionSpawned { session, .. } => {
                self.upsert(alias, session.clone());
                None
            }
            DaemonEvent::SessionRemoved { session_id, .. } => {
                let key = SessionKey::remote(alias, session_id.as_str());
                self.remove(&key);
                Some(key)
            }
            other => {
                let list = self.machines.entry(normalize(alias)).or_default();
                if let Some(session) = list.iter_mut().find(|s| &s.id == other.session_id()) {
                    apply_update(session, other);
                }
                None
            }
        }
    }

    /// Resolves `<alias>:t<n>` against that machine; `None` when `raw` is not a remote address.
    pub fn resolve_address(
        &self,
        raw: &str,
        is_remote_alias: impl Fn(&str) -> bool,
    ) -> Option<Result<SessionKey, String>> {
        let trimmed = raw.trim();
        let (Some(prefix), short) = crate::address::parse_session_address_token(trimmed)? else {
            return None;
        };
        let scope = MachineScope::from_space_machine(Some(prefix));
        let alias = scope.alias().filter(|alias| is_remote_alias(alias))?;
        Some(
            self.lookup(alias, short)
                .map(|session| SessionKey::new(scope.clone(), session.id.as_str()))
                .ok_or_else(|| format!("Session `{trimmed}` not found on {alias}")),
        )
    }

    pub fn contains(&self, key: &SessionKey) -> bool {
        self.get(key).is_some()
    }
}

fn apply_update(session: &mut SessionInfo, event: &DaemonEvent) {
    match event {
        DaemonEvent::SessionStatusChanged { current, .. } => session.status = current.clone(),
        DaemonEvent::SessionMetaUpdated {
            name, meta, labels, ..
        } => {
            session.meta = meta.clone();
            if let Some(labels) = labels {
                session.labels = labels.clone();
            }
            if let Some(name) = name {
                session.name = Some(name.clone());
            }
        }
        DaemonEvent::SessionExited {
            exit_code,
            signal,
            timestamp_ms,
            ..
        } => {
            session.process = ProcessState::Exited {
                exit_code: *exit_code,
                signal: signal.clone(),
                exited_at_ms: *timestamp_ms,
            };
        }
        DaemonEvent::SessionSpawned { .. } | DaemonEvent::SessionRemoved { .. } => {}
    }
}

fn normalize(alias: &str) -> String {
    alias.trim().to_ascii_lowercase()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use wells_protocol::{
        AgentKind, AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, SessionId, SessionMeta,
    };

    use super::*;

    pub(crate) fn session(id: &str, name: &str, address: &str) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: Some(address.to_owned()),
            name: Some(name.to_owned()),
            labels: BTreeMap::new(),
            command: vec!["/bin/sh".to_owned()],
            cwd: "/srv/app".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1,
            process: ProcessState::Running { pid: 7 },
            status: AgentStatus {
                state: AgentState::Idle,
                app: None,
                message: None,
                updated_at_ms: 1,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Codex),
                ..SessionMeta::default()
            },
        }
    }

    #[test]
    fn lookup_is_scoped_to_one_machine() {
        let mut store = RemoteSessions::default();
        store.replace("gpu", vec![session("aaaa0001", "worker", "t1")]);
        store.replace("build", vec![session("bbbb0001", "worker", "t1")]);
        assert_eq!(
            store.lookup("gpu", "worker").map(|s| s.id.as_str()),
            Some("aaaa0001")
        );
        assert_eq!(
            store.lookup("BUILD", "t1").map(|s| s.id.as_str()),
            Some("bbbb0001")
        );
        assert!(store.lookup("other", "worker").is_none());
        assert!(store.lookup("gpu", "bbbb0001").is_none());
    }

    #[test]
    fn lookup_rejects_ambiguous_id_prefix() {
        let mut store = RemoteSessions::default();
        store.replace(
            "gpu",
            vec![
                session("ab000001", "a", "t1"),
                session("ab000002", "b", "t2"),
            ],
        );
        assert!(store.lookup("gpu", "ab").is_none());
        assert_eq!(
            store.lookup("gpu", "ab000002").map(|s| s.id.as_str()),
            Some("ab000002")
        );
        assert!(store.lookup("gpu", " ").is_none());
    }

    #[test]
    fn get_never_answers_for_local_keys() {
        let mut store = RemoteSessions::default();
        store.replace("gpu", vec![session("aaaa0001", "worker", "t1")]);
        assert!(store.get(&SessionKey::local("aaaa0001")).is_none());
        assert!(store.contains(&SessionKey::remote("gpu", "aaaa0001")));
    }

    #[test]
    fn events_update_and_remove_only_the_reporting_machine() {
        let mut store = RemoteSessions::default();
        store.replace("gpu", vec![session("aaaa0001", "worker", "t1")]);
        store.replace("build", vec![session("aaaa0001", "worker", "t1")]);
        let removed = store.apply_event(
            "gpu",
            &DaemonEvent::SessionRemoved {
                session_id: SessionId::new("aaaa0001"),
                name: None,
                timestamp_ms: 2,
            },
        );
        assert_eq!(removed, Some(SessionKey::remote("gpu", "aaaa0001")));
        assert!(store.sessions("gpu").is_empty());
        assert_eq!(store.sessions("build").len(), 1);

        store.apply_event(
            "build",
            &DaemonEvent::SessionExited {
                session_id: SessionId::new("aaaa0001"),
                name: None,
                exit_code: Some(0),
                signal: None,
                timestamp_ms: 3,
            },
        );
        assert!(store.sessions("build")[0].process.is_exited());
    }

    #[test]
    fn remote_address_resolves_on_its_machine_only() {
        let mut store = RemoteSessions::default();
        store.replace("gpu", vec![session("aaaa0001", "worker", "t1")]);
        let known = |alias: &str| alias == "gpu";
        assert_eq!(
            store.resolve_address("gpu:t1", known),
            Some(Ok(SessionKey::remote("gpu", "aaaa0001")))
        );
        assert!(store.resolve_address("GPU:t2", known).unwrap().is_err());
        assert_eq!(store.resolve_address("t1", known), None);
        assert_eq!(store.resolve_address("local:t1", known), None);
        assert_eq!(store.resolve_address("prod:t1", known), None);
    }
}
