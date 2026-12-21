//! Release feed manifest (`wells-update.json`) and `SHA256SUMS` parsing.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::settings::{FeedLocation, validate_url};
use crate::distribution::{parse_xyz, split_build};

pub const MANIFEST_FILE: &str = "wells-update.json";
pub const CHECKSUMS_FILE: &str = "SHA256SUMS";
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default)]
    pub build: Option<String>,
    pub archive: String,
    pub sha256: String,
    #[serde(default)]
    pub notes: Option<String>,
}

impl ReleaseManifest {
    #[must_use]
    pub fn full_version(&self) -> String {
        match &self.build {
            Some(build) => format!("{}+{build}", self.version),
            None => self.version.clone(),
        }
    }
}

pub fn parse_manifest(raw: &str) -> Result<ReleaseManifest, String> {
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err("the release manifest is larger than 64 KiB".to_owned());
    }
    let mut manifest: ReleaseManifest =
        serde_json::from_str(raw).map_err(|err| format!("invalid release manifest: {err}"))?;
    let (core, inline) = split_build(&manifest.version);
    if parse_xyz(core).is_none() {
        return Err(format!(
            "manifest version {:?} is not X.Y.Z",
            manifest.version
        ));
    }
    let build = manifest.build.clone().or(inline.map(str::to_owned));
    if let Some(build) = &build
        && !build
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err(format!(
            "manifest build {build:?} has unexpected characters"
        ));
    }
    manifest.version = core.to_owned();
    manifest.build = build;
    manifest.sha256 = normalize_sha256(&manifest.sha256)?;
    if !manifest.archive.contains("://") {
        plain_file_name(&manifest.archive)?;
    }
    Ok(manifest)
}

pub fn normalize_sha256(raw: &str) -> Result<String, String> {
    let value = raw.trim().to_ascii_lowercase();
    if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(value)
    } else {
        Err(format!("{raw:?} is not a SHA-256 hex digest"))
    }
}

fn plain_file_name(name: &str) -> Result<&str, String> {
    let ok = !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.chars().any(char::is_control);
    if ok {
        Ok(name)
    } else {
        Err(format!(
            "archive {name:?} must be a file name next to the manifest"
        ))
    }
}

/// Where the manifest lives for a feed: a `.json` URL or file as given, otherwise
/// `wells-update.json` inside the feed directory.
#[must_use]
pub fn manifest_location(feed: &FeedLocation) -> FeedLocation {
    match feed {
        FeedLocation::Url(url) if url.ends_with(".json") => FeedLocation::Url(url.clone()),
        FeedLocation::Url(url) => {
            FeedLocation::Url(format!("{}/{MANIFEST_FILE}", url.trim_end_matches('/')))
        }
        FeedLocation::Path(path) if path.extension().is_some_and(|ext| ext == "json") => {
            FeedLocation::Path(path.clone())
        }
        FeedLocation::Path(path) => FeedLocation::Path(path.join(MANIFEST_FILE)),
    }
}

/// Resolves the archive named by a manifest that was read from `manifest_at`.
pub fn archive_location(
    manifest_at: &FeedLocation,
    manifest: &ReleaseManifest,
) -> Result<FeedLocation, String> {
    if manifest.archive.contains("://") {
        let FeedLocation::Url(feed_url) = manifest_at else {
            return Err("a local feed must name a local archive".to_owned());
        };
        let archive = validate_url(&manifest.archive)?;
        if feed_url.starts_with("https://") && !archive.starts_with("https://") {
            return Err(format!(
                "archive {archive:?} must use https:// like its feed"
            ));
        }
        return Ok(FeedLocation::Url(archive));
    }
    let name = plain_file_name(&manifest.archive)?;
    match manifest_at {
        FeedLocation::Url(url) => {
            let base = url.rsplit_once('/').map_or(url.as_str(), |(base, _)| base);
            Ok(FeedLocation::Url(format!("{base}/{name}")))
        }
        FeedLocation::Path(path) => Ok(FeedLocation::Path(
            path.parent().unwrap_or(Path::new("/")).join(name),
        )),
    }
}

/// Finds the digest for `file_name` in a `shasum -a 256` listing.
#[must_use]
pub fn checksum_for(listing: &str, file_name: &str) -> Option<String> {
    listing.lines().find_map(|line| {
        let (digest, name) = line.trim().split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name == file_name).then(|| normalize_sha256(digest).ok())?
    })
}

#[must_use]
pub fn sibling(path: &Path, name: &str) -> PathBuf {
    path.parent().unwrap_or(Path::new("/")).join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "AB12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    fn manifest(raw: &str) -> Result<ReleaseManifest, String> {
        parse_manifest(raw)
    }

    #[test]
    fn manifests_normalize_version_build_and_digest() {
        let parsed = manifest(&format!(
            r#"{{"version":"0.2.0+abc123","archive":"Wells-0.2.0-macos-arm64.zip","sha256":"{SUM}"}}"#
        ))
        .expect("valid");
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.build.as_deref(), Some("abc123"));
        assert_eq!(parsed.sha256, SUM.to_ascii_lowercase());
        assert_eq!(parsed.full_version(), "0.2.0+abc123");
    }

    #[test]
    fn manifests_reject_bad_versions_digests_builds_and_paths() {
        for raw in [
            format!(r#"{{"version":"v1","archive":"a.zip","sha256":"{SUM}"}}"#),
            r#"{"version":"1.0.0","archive":"a.zip","sha256":"abc"}"#.to_owned(),
            format!(r#"{{"version":"1.0.0","build":"a b","archive":"a.zip","sha256":"{SUM}"}}"#),
            format!(r#"{{"version":"1.0.0","archive":"../a.zip","sha256":"{SUM}"}}"#),
            format!(r#"{{"version":"1.0.0","archive":"","sha256":"{SUM}"}}"#),
            "not json".to_owned(),
            "x".repeat(MAX_MANIFEST_BYTES + 1),
        ] {
            assert!(manifest(&raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn manifest_and_archive_locations_follow_the_feed() {
        let dir = FeedLocation::Url("http://127.0.0.1:9/dist/".to_owned());
        let at = manifest_location(&dir);
        assert_eq!(
            at,
            FeedLocation::Url("http://127.0.0.1:9/dist/wells-update.json".into())
        );
        let parsed = manifest(&format!(
            r#"{{"version":"1.0.0","archive":"W.zip","sha256":"{SUM}"}}"#
        ))
        .expect("valid");
        assert_eq!(
            archive_location(&at, &parsed),
            Ok(FeedLocation::Url("http://127.0.0.1:9/dist/W.zip".into()))
        );
        let local = manifest_location(&FeedLocation::Path("/opt/dist".into()));
        assert_eq!(
            local,
            FeedLocation::Path("/opt/dist/wells-update.json".into())
        );
        assert_eq!(
            archive_location(&local, &parsed),
            Ok(FeedLocation::Path("/opt/dist/W.zip".into()))
        );
    }

    #[test]
    fn absolute_archive_urls_must_be_https_and_not_from_a_local_feed() {
        let mut parsed = manifest(&format!(
            r#"{{"version":"1.0.0","archive":"https://cdn.example.com/W.zip","sha256":"{SUM}"}}"#
        ))
        .expect("valid");
        let remote = FeedLocation::Url("https://example.com/f.json".into());
        assert!(archive_location(&remote, &parsed).is_ok());
        assert!(archive_location(&FeedLocation::Path("/opt/f.json".into()), &parsed).is_err());
        parsed.archive = "http://cdn.example.com/W.zip".to_owned();
        assert!(archive_location(&remote, &parsed).is_err());
    }

    #[test]
    fn the_github_release_feed_resolves_absolute_and_relative_archives() {
        let feed = FeedLocation::Url(
            "https://github.com/o/wells/releases/latest/download/wells-update.json".into(),
        );
        assert_eq!(manifest_location(&feed), feed);
        let absolute =
            "https://github.com/o/wells/releases/download/v0.2.0/Wells-0.2.0-macos-arm64.zip";
        let parsed = manifest(&format!(
            r#"{{"version":"0.2.0","build":"abc","archive":"{absolute}","sha256":"{SUM}"}}"#
        ))
        .expect("valid");
        assert_eq!(
            archive_location(&feed, &parsed),
            Ok(FeedLocation::Url(absolute.into()))
        );
        let relative = ReleaseManifest {
            archive: "Wells-0.2.0-macos-arm64.zip".into(),
            ..parsed.clone()
        };
        assert_eq!(
            archive_location(&feed, &relative),
            Ok(FeedLocation::Url(
                "https://github.com/o/wells/releases/latest/download/Wells-0.2.0-macos-arm64.zip"
                    .into()
            ))
        );
        let downgrade = ReleaseManifest {
            archive: "http://127.0.0.1:9/W.zip".into(),
            ..parsed
        };
        assert!(archive_location(&feed, &downgrade).is_err());
        let loopback = FeedLocation::Url("http://127.0.0.1:9/f.json".into());
        assert!(archive_location(&loopback, &downgrade).is_ok());
    }

    #[test]
    fn checksums_are_found_by_exact_file_name() {
        let listing = format!("{SUM}  Wells-1.zip\n{}  *wells-1.tar.gz\n", "0".repeat(64));
        assert_eq!(
            checksum_for(&listing, "Wells-1.zip"),
            Some(SUM.to_ascii_lowercase())
        );
        assert_eq!(
            checksum_for(&listing, "wells-1.tar.gz"),
            Some("0".repeat(64))
        );
        assert_eq!(checksum_for(&listing, "Wells-1"), None);
    }
}
