//! `update.json`: update mode, the background network switch, the feed and an optional CLI to keep paired.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::distribution::UpdateMode;

pub const UPDATE_SETTINGS_FILE: &str = "update.json";
pub const DEFAULT_FEED: &str =
    "https://github.com/enchang1017/wells/releases/latest/download/wells-update.json";
const MAX_SETTINGS_BYTES: u64 = 64 * 1024;
static SAVE_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub mode: UpdateMode,
    pub allow_network: bool,
    pub feed: Option<String>,
    pub cli_path: Option<PathBuf>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            mode: UpdateMode::Notify,
            allow_network: true,
            feed: None,
            cli_path: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedLocation {
    Url(String),
    Path(PathBuf),
}

impl FeedLocation {
    #[must_use]
    pub fn is_network(&self) -> bool {
        matches!(self, Self::Url(_))
    }

    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Url(url) => url.clone(),
            Self::Path(path) => path.display().to_string(),
        }
    }
}

impl UpdateSettings {
    /// The configured feed, or the official GitHub release feed when none is set.
    pub fn feed_location(&self) -> Result<FeedLocation, String> {
        parse_feed(self.effective_feed())
    }

    #[must_use]
    pub fn effective_feed(&self) -> &str {
        self.feed.as_deref().unwrap_or(DEFAULT_FEED)
    }

    #[must_use]
    pub fn uses_default_feed(&self) -> bool {
        self.feed.is_none()
    }

    #[must_use]
    pub fn background_checks(&self) -> bool {
        self.mode != UpdateMode::Manual && self.allow_network
    }

    pub fn validate(&self) -> Result<(), String> {
        self.feed_location()?;
        if let Some(cli) = &self.cli_path
            && !cli.is_absolute()
        {
            return Err(format!("cli_path {} must be absolute", cli.display()));
        }
        Ok(())
    }
}

/// Accepts `https://…`, `http://` on loopback only, or an absolute local path.
pub fn parse_feed(raw: &str) -> Result<FeedLocation, String> {
    let value = raw.trim();
    if value.is_empty() || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("{raw:?} is not a feed URL or absolute path"));
    }
    if value.starts_with('/') {
        if Path::new(value)
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(format!("feed path {value} must not contain '..'"));
        }
        return Ok(FeedLocation::Path(PathBuf::from(value)));
    }
    validate_url(value).map(FeedLocation::Url)
}

pub fn validate_url(value: &str) -> Result<String, String> {
    let Some((scheme, rest)) = value.split_once("://") else {
        return Err(format!("{value:?} is not a feed URL or absolute path"));
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default();
    let host_name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    if host_name.is_empty() || rest.contains('@') {
        return Err(format!("{value:?} has no usable host"));
    }
    match scheme {
        "https" => Ok(value.to_owned()),
        "http" if matches!(host_name, "127.0.0.1" | "localhost" | "[::1]") => Ok(value.to_owned()),
        "http" => Err(format!(
            "{value:?} must use https:// (http is only for loopback)"
        )),
        _ => Err(format!("{value:?} must use https://")),
    }
}

#[must_use]
pub fn settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join(UPDATE_SETTINGS_FILE)
}

pub fn load_update_settings(config_dir: &Path) -> Result<UpdateSettings, String> {
    let path = settings_path(config_dir);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(UpdateSettings::default());
        }
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    if meta.len() > MAX_SETTINGS_BYTES {
        return Err(format!("{} is too large", path.display()));
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let settings: UpdateSettings = serde_json::from_str(&raw)
        .map_err(|err| format!("{} is not valid update settings: {err}", path.display()))?;
    settings
        .validate()
        .map_err(|err| format!("{}: {err}", path.display()))?;
    Ok(settings)
}

pub fn save_update_settings(config_dir: &Path, settings: &UpdateSettings) -> Result<(), String> {
    settings.validate()?;
    std::fs::create_dir_all(config_dir)
        .map_err(|err| format!("cannot create {}: {err}", config_dir.display()))?;
    let path = settings_path(config_dir);
    let payload = serde_json::to_string_pretty(settings)
        .map_err(|err| format!("cannot encode update settings: {err}"))?;
    let nonce = SAVE_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!(".update.json.{}.{nonce}.tmp", std::process::id()));
    std::fs::write(&tmp, payload)
        .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {err}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feeds_accept_https_loopback_http_and_absolute_paths() {
        assert_eq!(
            parse_feed("https://example.com/wells/wells-update.json"),
            Ok(FeedLocation::Url(
                "https://example.com/wells/wells-update.json".to_owned()
            ))
        );
        assert!(parse_feed("http://127.0.0.1:8080/feed.json").is_ok());
        assert!(parse_feed("http://localhost/feed.json").is_ok());
        assert_eq!(
            parse_feed("/opt/wells/dist"),
            Ok(FeedLocation::Path(PathBuf::from("/opt/wells/dist")))
        );
    }

    #[test]
    fn feeds_reject_plain_http_other_schemes_relative_paths_and_credentials() {
        for bad in [
            "http://example.com/feed.json",
            "ftp://example.com/feed.json",
            "file:///tmp/feed.json",
            "relative/dist",
            "/opt/../etc",
            "https://user:pw@example.com/feed.json",
            "https:///feed.json",
            "https://exa mple.com",
            "",
        ] {
            assert!(parse_feed(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn missing_or_partial_settings_default_to_notify_over_the_github_feed() {
        let dir = std::env::temp_dir().join(format!("w-upd-defaults-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let defaults = load_update_settings(&dir).expect("defaults");
        assert_eq!(defaults, UpdateSettings::default());
        assert_eq!(defaults.mode, UpdateMode::Notify);
        assert!(defaults.allow_network && defaults.background_checks());
        assert!(defaults.uses_default_feed());
        assert_eq!(
            defaults.feed_location(),
            Ok(FeedLocation::Url(DEFAULT_FEED.to_owned()))
        );
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(settings_path(&dir), r#"{"feed":null}"#).expect("write");
        assert_eq!(load_update_settings(&dir), Ok(UpdateSettings::default()));
        std::fs::write(
            settings_path(&dir),
            r#"{"mode":"manual","allow_network":false}"#,
        )
        .expect("write");
        let explicit = load_update_settings(&dir).expect("explicit");
        assert_eq!(explicit.mode, UpdateMode::Manual);
        assert!(!explicit.allow_network && !explicit.background_checks());
        assert_eq!(explicit.effective_feed(), DEFAULT_FEED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_explicit_feed_wins_over_the_default() {
        let settings = UpdateSettings {
            feed: Some("/opt/wells/dist".to_owned()),
            ..UpdateSettings::default()
        };
        assert!(!settings.uses_default_feed());
        assert_eq!(
            settings.feed_location(),
            Ok(FeedLocation::Path(PathBuf::from("/opt/wells/dist")))
        );
        let notify_offline = UpdateSettings {
            allow_network: false,
            ..UpdateSettings::default()
        };
        assert!(!notify_offline.background_checks());
    }

    #[test]
    fn settings_round_trip_atomically() {
        let dir = std::env::temp_dir().join(format!("w-upd-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = UpdateSettings {
            mode: UpdateMode::Automatic,
            allow_network: false,
            feed: Some("https://example.com/f.json".to_owned()),
            cli_path: Some(PathBuf::from("/usr/local/bin/wells")),
        };
        save_update_settings(&dir, &settings).expect("save");
        assert_eq!(load_update_settings(&dir), Ok(settings));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_settings_files_are_reported_not_replaced() {
        let dir = std::env::temp_dir().join(format!("w-upd-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(settings_path(&dir), r#"{"mode":"sometimes"}"#).expect("write");
        assert!(load_update_settings(&dir).is_err());
        std::fs::write(settings_path(&dir), r#"{"feed":"http://example.com/f"}"#).expect("write");
        assert!(load_update_settings(&dir).unwrap_err().contains("https"));
        let bad = UpdateSettings {
            cli_path: Some(PathBuf::from("wells")),
            ..UpdateSettings::default()
        };
        assert!(save_update_settings(&dir, &bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
