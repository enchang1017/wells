//! Fake `Wells.app` bundles, release feeds and a fake `codesign` for update tests (F50).
//!
//! A bundle counts as signed when `Contents/_CodeSignature` exists; `team` inside it holds
//! the Team ID reported by the fake `codesign -dv`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::stub_exec::write_script;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeApp<'a> {
    pub version: &'a str,
    pub build: &'a str,
    pub signed: bool,
    pub team: Option<&'a str>,
    pub cli_works: bool,
}

impl<'a> FakeApp<'a> {
    pub fn new(version: &'a str, build: &'a str) -> Self {
        Self {
            version,
            build,
            signed: true,
            team: None,
            cli_works: true,
        }
    }

    pub fn team(self, team: &'a str) -> Self {
        Self {
            team: Some(team),
            ..self
        }
    }

    pub fn full_version(&self) -> String {
        format!("{}+{}", self.version, self.build)
    }

    /// Writes `<parent>/Wells.app` and returns its path.
    pub fn write(&self, parent: &Path) -> Result<PathBuf> {
        let app = parent.join("Wells.app");
        let macos = app.join("Contents/MacOS");
        fs::create_dir_all(&macos).with_context(|| format!("create {macos:?}"))?;
        fs::write(app.join("Contents/Info.plist"), self.plist())?;
        write_script(&macos, "wells-app", "exit 0")?;
        let cli = if self.cli_works {
            format!("echo \"wells {}\"", self.full_version())
        } else {
            "echo broken >&2\nexit 3".to_owned()
        };
        write_script(&macos, "wells", &cli)?;
        if self.signed {
            let sig = app.join("Contents/_CodeSignature");
            fs::create_dir_all(&sig)?;
            if let Some(team) = self.team {
                fs::write(sig.join("team"), team)?;
            }
        }
        Ok(app)
    }

    fn plist(&self) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n  \
             <key>CFBundleIdentifier</key><string>dev.wells.app</string>\n  \
             <key>CFBundleExecutable</key><string>wells-app</string>\n  \
             <key>CFBundleShortVersionString</key><string>{}</string>\n</dict>\n</plist>\n",
            self.version
        )
    }
}

/// Fake `codesign` honouring `--verify --deep --strict <app>` and `-dv <app>`.
pub fn write_fake_codesign(bin_dir: &Path) -> Result<PathBuf> {
    write_script(
        bin_dir,
        "codesign",
        r#"for last in "$@"; do :; done
sig="$last/Contents/_CodeSignature"
case "$1" in
  --verify) [ -d "$sig" ] || { echo "$last: code object is not signed at all" >&2; exit 1; } ;;
  -dv) if [ -f "$sig/team" ]; then echo "TeamIdentifier=$(cat "$sig/team")" >&2;
       else echo "Signature=adhoc" >&2; echo "TeamIdentifier=not set" >&2; fi ;;
  *) exit 2 ;;
esac"#,
    )
}

/// A release directory holding `Wells-<version>.zip` and `wells-update.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeRelease {
    pub dir: PathBuf,
    pub archive: String,
    pub sha256: String,
}

impl FakeRelease {
    /// Zips `app` with `ditto` and writes a manifest; `bad_sha` publishes a wrong digest.
    pub fn publish(app: &FakeApp<'_>, dir: &Path, bad_sha: bool) -> Result<Self> {
        let work = dir.join("build");
        let _ = fs::remove_dir_all(&work);
        let bundle = app.write(&work)?;
        let archive = format!("Wells-{}-macos-arm64.zip", app.version);
        let zip = dir.join(&archive);
        let _ = fs::remove_file(&zip);
        run(Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(&bundle)
            .arg(&zip))?;
        fs::remove_dir_all(&work)?;
        let sha256 = if bad_sha {
            "0".repeat(64)
        } else {
            sha256_of(&zip)?
        };
        let manifest = serde_json::json!({
            "version": app.version,
            "build": app.build,
            "archive": archive,
            "sha256": sha256,
        });
        fs::write(dir.join("wells-update.json"), manifest.to_string())?;
        Ok(Self {
            dir: dir.to_path_buf(),
            archive,
            sha256,
        })
    }

    pub fn manifest_bytes(&self) -> Result<Vec<u8>> {
        Ok(fs::read(self.dir.join("wells-update.json"))?)
    }

    pub fn archive_bytes(&self) -> Result<Vec<u8>> {
        Ok(fs::read(self.dir.join(&self.archive))?)
    }
}

fn sha256_of(path: &Path) -> Result<String> {
    let out = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .next()
        .map(str::to_owned)
        .context("shasum printed no digest")
}

fn run(command: &mut Command) -> Result<()> {
    let out = command.output()?;
    if !out.status.success() {
        bail!(
            "{command:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

/// Version printed by the app's bundled CLI, or `None` when it is missing or broken.
pub fn installed_version(app: &Path) -> Option<String> {
    let out = Command::new(app.join("Contents/MacOS/wells"))
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim().strip_prefix("wells ").map(str::to_owned)
}
