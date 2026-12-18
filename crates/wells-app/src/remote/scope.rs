//! Machine scope of a Space, pane or session and the `(machine, session)` key (ADR-0033).

use std::fmt;

use wells_core::LOCAL_MACHINE_ALIAS;

/// Daemon that owns a session: the local daemon or one registered remote machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MachineScope {
    Local,
    Remote(String),
}

impl MachineScope {
    /// Scope of a Space's `machine` field; empty and `local` mean the local daemon.
    pub fn from_space_machine(machine: Option<&str>) -> Self {
        match machine.map(str::trim).filter(|m| !m.is_empty()) {
            None => Self::Local,
            Some(m) if m.eq_ignore_ascii_case(LOCAL_MACHINE_ALIAS) => Self::Local,
            Some(m) => Self::Remote(m.to_ascii_lowercase()),
        }
    }

    pub fn remote(alias: &str) -> Self {
        Self::from_space_machine(Some(alias))
    }

    pub fn alias(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Remote(alias) => Some(alias),
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn label(&self) -> &str {
        self.alias().unwrap_or(LOCAL_MACHINE_ALIAS)
    }

    /// Whether a Space with `machine` belongs to this scope.
    pub fn owns_space_machine(&self, machine: Option<&str>) -> bool {
        Self::from_space_machine(machine) == *self
    }
}

impl fmt::Display for MachineScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Identity of one session across every connected daemon.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionKey {
    pub scope: MachineScope,
    pub id: String,
}

impl SessionKey {
    pub fn new(scope: MachineScope, id: impl Into<String>) -> Self {
        Self {
            scope,
            id: id.into(),
        }
    }

    pub fn local(id: impl Into<String>) -> Self {
        Self::new(MachineScope::Local, id)
    }

    pub fn remote(alias: &str, id: impl Into<String>) -> Self {
        Self::new(MachineScope::remote(alias), id)
    }

    /// Fully qualified target accepted by the CLI (`<alias>:<id>` or the bare local id).
    pub fn qualified(&self) -> String {
        match &self.scope {
            MachineScope::Local => self.id.clone(),
            MachineScope::Remote(alias) => format!("{alias}:{}", self.id),
        }
    }
}

/// Session target with the machine prefix resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedTarget {
    pub scope: MachineScope,
    pub target: String,
}

/// Splits `<alias>:<target>`, `local:<target>` or `<target>`.
///
/// A prefix that is neither `local` nor a known alias keeps the whole string as a local
/// target, matching `wells` CLI routing for colon-named local sessions.
pub fn parse_scoped_target(
    raw: &str,
    is_known_alias: impl Fn(&str) -> bool,
) -> Result<ScopedTarget, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Session target must not be empty".to_owned());
    }
    let Some((prefix, rest)) = trimmed.split_once(':') else {
        return Ok(ScopedTarget {
            scope: MachineScope::Local,
            target: trimmed.to_owned(),
        });
    };
    let prefix = prefix.trim();
    let rest = rest.trim();
    let scope = if prefix.eq_ignore_ascii_case(LOCAL_MACHINE_ALIAS) {
        MachineScope::Local
    } else if is_known_alias(&prefix.to_ascii_lowercase()) {
        MachineScope::remote(prefix)
    } else {
        return Ok(ScopedTarget {
            scope: MachineScope::Local,
            target: trimmed.to_owned(),
        });
    };
    if rest.is_empty() {
        return Err(format!("Missing session after `{prefix}:`"));
    }
    Ok(ScopedTarget {
        scope,
        target: rest.to_owned(),
    })
}

/// Whether an event emitted by the backend for `event_scope` may touch a pane in `pane_scope`.
pub fn pane_event_accepted(event_scope: &MachineScope, pane_scope: Option<&MachineScope>) -> bool {
    pane_scope.is_some_and(|scope| scope == event_scope)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(alias: &str) -> bool {
        matches!(alias, "gpu" | "build-mac")
    }

    #[test]
    fn space_machine_maps_empty_and_local_to_local_scope() {
        assert_eq!(MachineScope::from_space_machine(None), MachineScope::Local);
        assert_eq!(
            MachineScope::from_space_machine(Some("  ")),
            MachineScope::Local
        );
        assert_eq!(
            MachineScope::from_space_machine(Some("LOCAL")),
            MachineScope::Local
        );
        assert_eq!(
            MachineScope::from_space_machine(Some(" GPU ")),
            MachineScope::Remote("gpu".to_owned())
        );
    }

    #[test]
    fn keys_with_same_id_on_different_machines_are_distinct() {
        let local = SessionKey::local("a1b2c3d4");
        let remote = SessionKey::remote("gpu", "a1b2c3d4");
        let other = SessionKey::remote("build-mac", "a1b2c3d4");
        assert_ne!(local, remote);
        assert_ne!(remote, other);
        assert_eq!(remote, SessionKey::remote("GPU", "a1b2c3d4"));
        let set: std::collections::HashSet<_> = [local, remote, other].into_iter().collect();
        assert_eq!(set.len(), 3);
    }

    #[test]
    fn qualified_target_prefixes_remote_alias_only() {
        assert_eq!(SessionKey::local("t1").qualified(), "t1");
        assert_eq!(SessionKey::remote("gpu", "t1").qualified(), "gpu:t1");
    }

    #[test]
    fn parse_routes_known_alias_and_local_prefix() {
        let remote = parse_scoped_target("gpu:worker", known).unwrap();
        assert_eq!(remote.scope, MachineScope::remote("gpu"));
        assert_eq!(remote.target, "worker");
        let upper = parse_scoped_target("GPU:t3", known).unwrap();
        assert_eq!(upper.scope, MachineScope::remote("gpu"));
        let local = parse_scoped_target("local:worker", known).unwrap();
        assert_eq!(local.scope, MachineScope::Local);
        assert_eq!(local.target, "worker");
        let bare = parse_scoped_target("worker", known).unwrap();
        assert_eq!(bare.scope, MachineScope::Local);
    }

    #[test]
    fn parse_keeps_unknown_prefix_as_local_name() {
        let parsed = parse_scoped_target("ns:worker", known).unwrap();
        assert_eq!(parsed.scope, MachineScope::Local);
        assert_eq!(parsed.target, "ns:worker");
    }

    #[test]
    fn parse_rejects_empty_targets() {
        assert!(parse_scoped_target("  ", known).is_err());
        assert!(parse_scoped_target("gpu:", known).is_err());
        assert!(parse_scoped_target("local: ", known).is_err());
    }

    #[test]
    fn pane_events_only_apply_within_their_scope() {
        let gpu = MachineScope::remote("gpu");
        assert!(pane_event_accepted(&gpu, Some(&gpu)));
        assert!(!pane_event_accepted(&gpu, Some(&MachineScope::Local)));
        assert!(!pane_event_accepted(&MachineScope::Local, Some(&gpu)));
        assert!(!pane_event_accepted(&gpu, None));
    }
}
