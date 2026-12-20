//! Reads the identity, version and signature of a `Wells.app` bundle.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::tools::UpdateTools;

pub const BUNDLE_ID: &str = "dev.wells.app";
pub const APP_NAME: &str = "Wells.app";
pub const BUNDLE_CLI: &str = "Contents/MacOS/wells";
const BUNDLE_GUI: &str = "Contents/MacOS/wells-app";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "detail")]
pub enum Signature {
    Invalid(String),
    AdHoc,
    Team(String),
}

impl Signature {
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !matches!(self, Self::Invalid(_))
    }

    #[must_use]
    pub fn team(&self) -> Option<&str> {
        match self {
            Self::Team(team) => Some(team),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BundleInfo {
    pub path: PathBuf,
    pub bundle_id: String,
    pub short_version: String,
    pub cli_version: String,
    pub signature: Signature,
}

impl BundleInfo {
    #[must_use]
    pub fn cli_path(&self) -> PathBuf {
        self.path.join(BUNDLE_CLI)
    }
}

/// Reads `Info.plist`, runs the bundled CLI's `--version`, and checks the signature.
pub fn inspect_bundle(tools: &UpdateTools, app: &Path) -> Result<BundleInfo, String> {
    let plist_path = app.join("Contents/Info.plist");
    let plist = std::fs::read_to_string(&plist_path)
        .map_err(|err| format!("cannot read {}: {err}", plist_path.display()))?;
    let bundle_id = plist_string(&plist, "CFBundleIdentifier")
        .ok_or_else(|| format!("{} has no CFBundleIdentifier", plist_path.display()))?;
    let short_version = plist_string(&plist, "CFBundleShortVersionString")
        .ok_or_else(|| format!("{} has no CFBundleShortVersionString", plist_path.display()))?;
    if !app.join(BUNDLE_GUI).is_file() {
        return Err(format!("{} is missing {BUNDLE_GUI}", app.display()));
    }
    let cli_version = bundled_cli_version(tools, &app.join(BUNDLE_CLI))?;
    Ok(BundleInfo {
        path: app.to_path_buf(),
        bundle_id,
        short_version,
        cli_version,
        signature: read_signature(tools, app),
    })
}

pub fn bundled_cli_version(tools: &UpdateTools, cli: &Path) -> Result<String, String> {
    let out = tools.run_program(cli, &["--version".as_ref()], tools.timeout)?;
    if !out.status.success() {
        return Err(format!(
            "{} --version failed: {}",
            cli.display(),
            out.first_error_line()
        ));
    }
    parse_cli_version(&out.stdout_text())
        .ok_or_else(|| format!("{} printed no `wells <version>` line", cli.display()))
}

fn read_signature(tools: &UpdateTools, app: &Path) -> Signature {
    let verify = ["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref()];
    let args: Vec<&std::ffi::OsStr> = verify.into_iter().chain([app.as_os_str()]).collect();
    match tools.run("codesign", &args) {
        Ok(out) if out.status.success() => {}
        Ok(out) => return Signature::Invalid(out.first_error_line()),
        Err(err) => return Signature::Invalid(err),
    }
    match tools.run("codesign", &["-dv".as_ref(), app.as_os_str()]) {
        Ok(out) => parse_team(&out.stderr).map_or(Signature::AdHoc, Signature::Team),
        Err(err) => Signature::Invalid(err),
    }
}

#[must_use]
pub fn parse_cli_version(stdout: &str) -> Option<String> {
    let line = stdout.lines().next()?.trim();
    let version = line.strip_prefix("wells ")?.trim();
    (!version.is_empty() && !version.contains(char::is_whitespace)).then(|| version.to_owned())
}

#[must_use]
pub fn parse_team(codesign_details: &str) -> Option<String> {
    codesign_details.lines().find_map(|line| {
        let team = line.trim().strip_prefix("TeamIdentifier=")?.trim();
        (!team.is_empty() && team != "not set").then(|| team.to_owned())
    })
}

/// Value of `<key>name</key><string>value</string>` in an XML property list.
#[must_use]
pub fn plist_string(xml: &str, key: &str) -> Option<String> {
    let marker = format!("<key>{key}</key>");
    let rest = &xml[xml.find(&marker)? + marker.len()..];
    let rest = rest.trim_start().strip_prefix("<string>")?;
    let value = rest[..rest.find("</string>")?].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_strings_are_read_by_key() {
        let xml = "<dict>\n  <key>CFBundleIdentifier</key><string>dev.wells.app</string>\n  \
                   <key>CFBundleShortVersionString</key>\n  <string>0.2.0</string>\n  \
                   <key>Empty</key><string> </string></dict>";
        assert_eq!(
            plist_string(xml, "CFBundleIdentifier").as_deref(),
            Some(BUNDLE_ID)
        );
        assert_eq!(
            plist_string(xml, "CFBundleShortVersionString").as_deref(),
            Some("0.2.0")
        );
        assert_eq!(plist_string(xml, "Empty"), None);
        assert_eq!(plist_string(xml, "Missing"), None);
    }

    #[test]
    fn cli_versions_and_team_ids_are_parsed() {
        assert_eq!(
            parse_cli_version("wells 0.1.0+abc\n").as_deref(),
            Some("0.1.0+abc")
        );
        assert_eq!(parse_cli_version("other 0.1.0"), None);
        assert_eq!(parse_cli_version("wells "), None);
        let details = "Executable=/x\nTeamIdentifier=ABCDE12345\n";
        assert_eq!(parse_team(details).as_deref(), Some("ABCDE12345"));
        assert_eq!(parse_team("TeamIdentifier=not set\n"), None);
        assert_eq!(parse_team("Signature=adhoc\n"), None);
    }
}
