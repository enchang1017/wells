use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const ENV_WELLS_CONFIG_DIR: &str = "WELLS_CONFIG_DIR";
pub const ENV_WELLS_KEYCHAIN_COMMAND: &str = "WELLS_KEYCHAIN_COMMAND";
pub const JIRA_CONFIG_FILE: &str = "jira.json";
pub const KEYCHAIN_SERVICE: &str = "wells.jira";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JiraFlavor {
    Cloud,
    DataCenter,
}

impl JiraFlavor {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::DataCenter => "data_center",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "cloud" => Ok(Self::Cloud),
            "dc" | "data_center" | "datacenter" | "server" => Ok(Self::DataCenter),
            other => Err(format!(
                "unknown Jira flavor {other:?}; use `cloud` or `dc`"
            )),
        }
    }

    #[must_use]
    pub fn infer(base_url: &str) -> Self {
        if host_of(base_url).is_some_and(|host| host.ends_with(".atlassian.net")) {
            Self::Cloud
        } else {
            Self::DataCenter
        }
    }

    #[must_use]
    pub const fn search_path(self) -> &'static str {
        match self {
            Self::Cloud => "/rest/api/3/search/jql",
            Self::DataCenter => "/rest/api/2/search",
        }
    }

    #[must_use]
    pub const fn read_api(self) -> &'static str {
        match self {
            Self::Cloud => "/rest/api/3",
            Self::DataCenter => "/rest/api/2",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraConfig {
    pub base_url: String,
    pub flavor: JiraFlavor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl JiraConfig {
    pub fn new(
        base_url: &str,
        flavor: Option<JiraFlavor>,
        email: Option<&str>,
    ) -> Result<Self, String> {
        let base_url = normalize_base_url(base_url)?;
        let flavor = flavor.unwrap_or_else(|| JiraFlavor::infer(&base_url));
        let email = email
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(str::to_owned);
        if let Some(email) = &email
            && (!email.contains('@') || email.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            return Err(format!("{email:?} is not an email address"));
        }
        if flavor == JiraFlavor::Cloud && email.is_none() {
            return Err(
                "Jira Cloud needs --email (API tokens are used with your Atlassian email)"
                    .to_owned(),
            );
        }
        Ok(Self {
            base_url,
            flavor,
            email,
        })
    }

    #[must_use]
    pub fn keychain_account(&self) -> String {
        match &self.email {
            Some(email) => format!("{email}@{}", host_of(&self.base_url).unwrap_or_default()),
            None => host_of(&self.base_url).unwrap_or_default().to_owned(),
        }
    }

    #[must_use]
    pub fn browse_url(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.base_url)
    }
}

#[must_use]
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host.split(':').next()?;
    (!host.is_empty()).then_some(host)
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

pub fn normalize_base_url(raw: &str) -> Result<String, String> {
    let url = raw.trim().trim_end_matches('/');
    let bad = || format!("{raw:?} is not a Jira site URL such as https://your-site.atlassian.net");
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\\')
    {
        return Err(bad());
    }
    let host = host_of(url).ok_or_else(bad)?;
    let rest = &url[url.find("://").ok_or_else(bad)? + 3..];
    if rest.contains(['?', '#']) || rest.split('/').next().is_some_and(|a| a.contains('@')) {
        return Err(bad());
    }
    match url.split_once("://").map(|(scheme, _)| scheme) {
        Some("https") => Ok(url.to_owned()),
        Some("http") if is_loopback(host) => Ok(url.to_owned()),
        Some("http") => Err(format!("{raw:?} must use https://")),
        _ => Err(bad()),
    }
}

#[must_use]
pub fn default_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_WELLS_CONFIG_DIR).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config").join("wells"))
}

#[must_use]
pub fn config_path(dir: &Path) -> PathBuf {
    dir.join(JIRA_CONFIG_FILE)
}

pub fn load_config(dir: &Path) -> Result<Option<JiraConfig>, String> {
    let path = config_path(dir);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    if meta.len() > MAX_CONFIG_BYTES {
        return Err(format!("{} is too large", path.display()));
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let config: JiraConfig = serde_json::from_str(&raw)
        .map_err(|err| format!("{} is not valid Jira config: {err}", path.display()))?;
    JiraConfig::new(
        &config.base_url,
        Some(config.flavor),
        config.email.as_deref(),
    )
    .map(Some)
}

pub fn save_config(dir: &Path, config: &JiraConfig) -> Result<PathBuf, String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    let path = config_path(dir);
    let tmp = dir.join(format!(".{JIRA_CONFIG_FILE}.tmp"));
    let body = serde_json::to_string_pretty(config).map_err(|err| err.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
    file.write_all(body.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|err| format!("cannot save {}: {err}", path.display()))?;
    Ok(path)
}

pub fn remove_config(dir: &Path) -> Result<bool, String> {
    let path = config_path(dir);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("cannot remove {}: {err}", path.display())),
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[must_use]
pub fn base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(BASE64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
