use std::collections::BTreeSet;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

pub const STATE_SCOPES: &[&str] = &["sessions.read", "layout.read"];

const MAX_PATH_GRANTS: usize = 16;
const MAX_PATH_CHARS: usize = 512;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileGrants {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
}

impl FileGrants {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.read.is_empty() && self.write.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default)]
    pub network: bool,
    #[serde(default)]
    pub files: FileGrants,
    #[serde(default)]
    pub process: bool,
    #[serde(default)]
    pub state: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PermissionKind {
    Network,
    Files,
    Process,
    State,
}

impl PermissionKind {
    pub const ALL: [PermissionKind; 4] = [Self::Network, Self::Files, Self::Process, Self::State];

    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Files => "files",
            Self::Process => "process",
            Self::State => "state",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.id() == raw.trim())
            .ok_or_else(|| {
                format!("unknown permission `{raw}` (expected network, files, process or state)")
            })
    }
}

impl Permissions {
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn without(&self, withheld: &BTreeSet<PermissionKind>) -> Self {
        let mut granted = self.clone();
        for kind in withheld {
            match kind {
                PermissionKind::Network => granted.network = false,
                PermissionKind::Files => granted.files = FileGrants::default(),
                PermissionKind::Process => granted.process = false,
                PermissionKind::State => granted.state.clear(),
            }
        }
        granted
    }

    #[must_use]
    pub fn is_within(&self, requested: &Permissions) -> bool {
        let subset = |have: &[String], allowed: &[String]| have.iter().all(|p| allowed.contains(p));
        (!self.network || requested.network)
            && (!self.process || requested.process)
            && subset(&self.files.read, &requested.files.read)
            && subset(&self.files.write, &requested.files.write)
            && subset(&self.state, &requested.state)
    }

    #[must_use]
    pub fn grants_scope(&self, scope: &str) -> bool {
        self.state.iter().any(|s| s == scope)
    }

    #[must_use]
    pub fn describe(&self) -> Vec<String> {
        let yes_no = |flag: bool| if flag { "allowed" } else { "denied" };
        let list = |items: &[String]| {
            if items.is_empty() {
                "none".to_owned()
            } else {
                items.join(", ")
            }
        };
        vec![
            format!("network: {} (IP sockets only)", yes_no(self.network)),
            format!("files.read: {}", list(&self.files.read)),
            format!("files.write: {}", list(&self.files.write)),
            format!("process: {} (spawn subprocesses)", yes_no(self.process)),
            format!("state: {}", list(&self.state)),
        ]
    }

    pub fn validate(&self) -> Result<(), String> {
        validate_path_list("files.read", &self.files.read)?;
        validate_path_list("files.write", &self.files.write)?;
        let mut seen = BTreeSet::new();
        for scope in &self.state {
            if !STATE_SCOPES.contains(&scope.as_str()) {
                return Err(format!(
                    "unknown state scope `{scope}` (known: {})",
                    STATE_SCOPES.join(", ")
                ));
            }
            if !seen.insert(scope) {
                return Err(format!("state scope `{scope}` is listed twice"));
            }
        }
        Ok(())
    }
}

fn validate_path_list(field: &str, paths: &[String]) -> Result<(), String> {
    if paths.len() > MAX_PATH_GRANTS {
        return Err(format!(
            "permissions.{field} lists more than {MAX_PATH_GRANTS} paths"
        ));
    }
    let mut seen = BTreeSet::new();
    for path in paths {
        validate_grant_path(path).map_err(|err| format!("permissions.{field}: {err}"))?;
        if !seen.insert(path) {
            return Err(format!("permissions.{field}: `{path}` is listed twice"));
        }
    }
    Ok(())
}

pub fn validate_grant_path(raw: &str) -> Result<(), String> {
    if raw.is_empty() || raw.chars().count() > MAX_PATH_CHARS {
        return Err(format!(
            "path must be 1–{MAX_PATH_CHARS} characters: `{raw}`"
        ));
    }
    if raw.chars().any(|c| c.is_control() || c == '"' || c == '\\') {
        return Err(format!(
            "path `{raw}` contains control characters, quotes or backslashes"
        ));
    }
    let rest = if raw == "~" {
        ""
    } else if let Some(rest) = raw.strip_prefix("~/") {
        rest
    } else if raw.starts_with('/') {
        raw
    } else {
        return Err(format!("path `{raw}` must be absolute or start with `~/`"));
    };
    if raw == "/" {
        return Err("granting the whole file system (`/`) is not allowed".to_owned());
    }
    let escapes = Path::new(rest)
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir));
    if escapes {
        return Err(format!("path `{raw}` must not contain `.` or `..`"));
    }
    Ok(())
}
