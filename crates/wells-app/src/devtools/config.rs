//! `<config_dir>/devtools.json`: which networked sources the user enabled (both off by default)
//! and the user's log entries — files to tail and links (Grafana, Jaeger, Datadog …) that open in
//! the browser. Wells never fetches a link itself.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wells_core::statefile::write_json_atomic;

pub const CONFIG_FILE: &str = "devtools.json";
pub const CONFIG_VERSION: u32 = 1;
pub const MAX_ENTRIES: usize = 50;
const MAX_NAME_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevSource {
    Kubernetes,
    Docker,
}

impl DevSource {
    pub const ALL: [Self; 2] = [Self::Kubernetes, Self::Docker];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Kubernetes => "kubernetes",
            Self::Docker => "docker",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Kubernetes => "Kubernetes",
            Self::Docker => "Docker",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "kubernetes" | "k8s" | "kubectl" => Ok(Self::Kubernetes),
            "docker" => Ok(Self::Docker),
            other => Err(format!("unknown source `{other}` (kubernetes or docker)")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogFileEntry {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkEntry {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DevToolsConfig {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub kubernetes: bool,
    #[serde(default)]
    pub docker: bool,
    #[serde(default)]
    pub log_files: Vec<LogFileEntry>,
    #[serde(default)]
    pub links: Vec<LinkEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedConfig {
    pub config: DevToolsConfig,
    pub warning: Option<String>,
}

impl DevToolsConfig {
    #[must_use]
    pub const fn enabled(&self, source: DevSource) -> bool {
        match source {
            DevSource::Kubernetes => self.kubernetes,
            DevSource::Docker => self.docker,
        }
    }

    #[must_use]
    pub fn with_source(&self, source: DevSource, enabled: bool) -> Self {
        let mut next = self.clone();
        match source {
            DevSource::Kubernetes => next.kubernetes = enabled,
            DevSource::Docker => next.docker = enabled,
        }
        next
    }

    fn has_name(&self, name: &str) -> bool {
        self.log_files.iter().any(|e| e.name == name) || self.links.iter().any(|e| e.name == name)
    }

    fn check_room(&self, name: &str) -> Result<String, String> {
        let name = validate_name(name)?;
        if self.has_name(&name) {
            return Err(format!("an entry named `{name}` already exists"));
        }
        if self.log_files.len() + self.links.len() >= MAX_ENTRIES {
            return Err(format!("at most {MAX_ENTRIES} log entries"));
        }
        Ok(name)
    }

    pub fn with_log_file(&self, name: &str, path: &str) -> Result<Self, String> {
        let name = self.check_room(name)?;
        let mut next = self.clone();
        next.log_files.push(LogFileEntry {
            name,
            path: validate_log_path(path)?,
        });
        Ok(next)
    }

    pub fn with_link(&self, name: &str, url: &str) -> Result<Self, String> {
        let name = self.check_room(name)?;
        let mut next = self.clone();
        next.links.push(LinkEntry {
            name,
            url: validate_link_url(url)?,
        });
        Ok(next)
    }

    pub fn without_entry(&self, name: &str) -> Result<Self, String> {
        if !self.has_name(name) {
            return Err(format!("no log entry named `{name}`"));
        }
        let mut next = self.clone();
        next.log_files.retain(|e| e.name != name);
        next.links.retain(|e| e.name != name);
        Ok(next)
    }

    #[must_use]
    pub fn link(&self, name: &str) -> Option<&LinkEntry> {
        self.links.iter().find(|e| e.name == name)
    }

    #[must_use]
    pub fn log_file(&self, name: &str) -> Option<&LogFileEntry> {
        self.log_files.iter().find(|e| e.name == name)
    }
}

pub fn validate_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("name must be 1–{MAX_NAME_CHARS} characters"));
    }
    if name.chars().any(char::is_control) {
        return Err("name must not contain control characters".to_owned());
    }
    Ok(name.to_owned())
}

pub fn validate_log_path(raw: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(raw.trim());
    if !path.is_absolute() || raw.chars().any(char::is_control) {
        return Err(format!(
            "log file `{}` must be an absolute path",
            raw.trim()
        ));
    }
    Ok(path)
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// `https://` anywhere, `http://` only for this Mac; no spaces, no credentials in the URL.
pub fn validate_link_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    let bad = || format!("`{url}` must be an https:// URL (http:// only for localhost)");
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad());
    }
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(bad());
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => authority,
    };
    match scheme {
        "https" => Ok(url.to_owned()),
        "http" if is_loopback(host) => Ok(url.to_owned()),
        _ => Err(bad()),
    }
}

#[must_use]
pub fn config_path(dir: &Path) -> PathBuf {
    dir.join(CONFIG_FILE)
}

fn set_aside(path: &Path, why: &str) -> LoadedConfig {
    let aside = path.with_extension("json.corrupt");
    let moved = std::fs::rename(path, &aside).is_ok();
    LoadedConfig {
        config: DevToolsConfig::default(),
        warning: Some(if moved {
            format!(
                "{} was unreadable ({why}); moved to {} and started fresh",
                path.display(),
                aside.display()
            )
        } else {
            format!("{} was unreadable ({why})", path.display())
        }),
    }
}

/// Missing file: everything off. Unreadable or newer file: set aside as `.corrupt`.
#[must_use]
pub fn load_config(dir: &Path) -> LoadedConfig {
    let path = config_path(dir);
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return LoadedConfig::default(),
        Err(err) => {
            return LoadedConfig {
                config: DevToolsConfig::default(),
                warning: Some(format!("cannot read {}: {err}", path.display())),
            };
        }
    };
    match serde_json::from_slice::<DevToolsConfig>(&raw) {
        Ok(config) if config.version > CONFIG_VERSION => {
            set_aside(&path, &format!("version {} is newer", config.version))
        }
        Ok(config) => LoadedConfig {
            config,
            warning: None,
        },
        Err(err) => set_aside(&path, &err.to_string()),
    }
}

pub fn save_config(dir: &Path, config: &DevToolsConfig) -> Result<(), String> {
    let stored = DevToolsConfig {
        version: CONFIG_VERSION,
        ..config.clone()
    };
    write_json_atomic(&config_path(dir), &stored)
        .map_err(|err| format!("cannot save {}: {err}", config_path(dir).display()))
}
