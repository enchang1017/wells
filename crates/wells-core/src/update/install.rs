//! Swaps a verified bundle into place, keeps the previous copy, and rolls back on failure.
//!
//! Only the app bundle, the optional paired CLI and the backup folder are written. No
//! process is signalled; a running daemon keeps its already-open executable.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::bundle::{APP_NAME, BundleInfo, bundled_cli_version};
use super::tools::UpdateTools;

const PREVIOUS_RECORD: &str = "previous.json";
const EXDEV: i32 = 18;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallTarget {
    pub app: PathBuf,
    pub cli: Option<PathBuf>,
    pub backup_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviousRecord {
    pub version: String,
    pub replaced_by: String,
    pub saved_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallReport {
    pub installed: String,
    pub previous: Option<String>,
    pub cli_updated: bool,
}

impl InstallTarget {
    #[must_use]
    pub fn backup_app(&self) -> PathBuf {
        self.backup_dir.join(APP_NAME)
    }

    #[must_use]
    pub fn backup_cli(&self) -> PathBuf {
        self.backup_dir.join("wells")
    }

    #[must_use]
    pub fn previous(&self) -> Option<PreviousRecord> {
        if !self.backup_app().is_dir() {
            return None;
        }
        let raw = fs::read_to_string(self.backup_dir.join(PREVIOUS_RECORD)).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Directory next to the app where packages are unpacked, so the final swap is a rename.
    #[must_use]
    pub fn staging_dir(&self) -> PathBuf {
        let nonce = now_ms();
        self.app_parent()
            .join(format!(".wells-update-{}-{nonce}", std::process::id()))
    }

    fn app_parent(&self) -> PathBuf {
        self.app.parent().unwrap_or(Path::new("/")).to_path_buf()
    }
}

/// Installs `staged` (already inside [`InstallTarget::staging_dir`]) over the app.
pub fn install_staged(
    tools: &UpdateTools,
    target: &InstallTarget,
    staged: &BundleInfo,
) -> Result<InstallReport, String> {
    let previous = installed_version(tools, &target.app);
    fs::create_dir_all(&target.backup_dir)
        .map_err(|err| format!("cannot create {}: {err}", target.backup_dir.display()))?;
    remove_path(&target.backup_app())?;
    let had_app = target.app.exists();
    if had_app {
        move_tree(tools, &target.app, &target.backup_app())?;
    }
    if let Err(err) = place_and_verify(tools, target, staged) {
        return Err(restore_after_failure(tools, target, had_app, err));
    }
    let cli_updated = match &target.cli {
        Some(cli) => match install_cli(&staged_cli(target), cli, &target.backup_cli()) {
            Ok(()) => true,
            Err(err) => return Err(restore_after_failure(tools, target, had_app, err)),
        },
        None => false,
    };
    if had_app {
        write_record(target, previous.as_deref(), &staged.cli_version)?;
    }
    Ok(InstallReport {
        installed: staged.cli_version.clone(),
        previous,
        cli_updated,
    })
}

fn staged_cli(target: &InstallTarget) -> PathBuf {
    target.app.join(super::bundle::BUNDLE_CLI)
}

fn place_and_verify(
    tools: &UpdateTools,
    target: &InstallTarget,
    staged: &BundleInfo,
) -> Result<(), String> {
    fs::rename(&staged.path, &target.app).map_err(|err| {
        format!(
            "cannot move the new app into {}: {err}",
            target.app.display()
        )
    })?;
    let installed = bundled_cli_version(tools, &staged_cli(target))?;
    if installed != staged.cli_version {
        return Err(format!(
            "installed app reports {installed}, expected {}",
            staged.cli_version
        ));
    }
    Ok(())
}

fn restore_after_failure(
    tools: &UpdateTools,
    target: &InstallTarget,
    had_app: bool,
    cause: String,
) -> String {
    if !had_app {
        let _ = remove_path(&target.app);
        return format!("{cause}; nothing was installed");
    }
    let restored =
        remove_path(&target.app).and_then(|()| move_tree(tools, &target.backup_app(), &target.app));
    match restored {
        Ok(()) => format!("{cause}; the previous app was restored"),
        Err(err) => format!("{cause}; restoring the previous app also failed: {err}"),
    }
}

fn install_cli(new_cli: &Path, cli: &Path, backup: &Path) -> Result<(), String> {
    if cli.is_file() {
        fs::copy(cli, backup)
            .map_err(|err| format!("cannot keep a copy of {}: {err}", cli.display()))?;
    }
    replace_file(new_cli, cli)
}

fn replace_file(src: &Path, dest: &Path) -> Result<(), String> {
    let parent = dest.parent().unwrap_or(Path::new("/"));
    let tmp = parent.join(format!(
        ".wells-update-cli-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let result = fs::copy(src, &tmp)
        .and_then(|_| fs::rename(&tmp, dest))
        .map_err(|err| format!("cannot replace {}: {err}", dest.display()));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Swaps the installed app (and paired CLI) with the kept previous copy.
pub fn rollback(tools: &UpdateTools, target: &InstallTarget) -> Result<InstallReport, String> {
    let backup = target.backup_app();
    if !backup.is_dir() {
        return Err(format!(
            "no previous app is kept in {}",
            target.backup_dir.display()
        ));
    }
    let current = installed_version(tools, &target.app);
    let restored = bundled_cli_version(tools, &backup.join(super::bundle::BUNDLE_CLI))?;
    let swap = target.backup_dir.join("Wells.app.swap");
    remove_path(&swap)?;
    if target.app.exists() {
        move_tree(tools, &target.app, &swap)?;
    }
    if let Err(err) = move_tree(tools, &backup, &target.app) {
        let _ = move_tree(tools, &swap, &target.app);
        return Err(err);
    }
    if swap.exists() {
        move_tree(tools, &swap, &backup)?;
    }
    let cli_updated = swap_cli(target)?;
    match &current {
        Some(current) => write_record(target, Some(current), &restored)?,
        None => {
            let _ = fs::remove_file(target.backup_dir.join(PREVIOUS_RECORD));
        }
    }
    Ok(InstallReport {
        installed: restored,
        previous: current,
        cli_updated,
    })
}

fn swap_cli(target: &InstallTarget) -> Result<bool, String> {
    let (Some(cli), backup) = (&target.cli, target.backup_cli()) else {
        return Ok(false);
    };
    if !backup.is_file() {
        return Ok(false);
    }
    let hold = target.backup_dir.join("wells.swap");
    if cli.is_file() {
        fs::copy(cli, &hold).map_err(|err| format!("cannot keep {}: {err}", cli.display()))?;
    }
    replace_file(&backup, cli)?;
    if hold.is_file() {
        fs::rename(&hold, &backup).map_err(|err| format!("cannot keep the CLI copy: {err}"))?;
    }
    Ok(true)
}

fn installed_version(tools: &UpdateTools, app: &Path) -> Option<String> {
    bundled_cli_version(tools, &app.join(super::bundle::BUNDLE_CLI)).ok()
}

fn write_record(target: &InstallTarget, version: Option<&str>, by: &str) -> Result<(), String> {
    let record = PreviousRecord {
        version: version.unwrap_or("unknown").to_owned(),
        replaced_by: by.to_owned(),
        saved_at_ms: now_ms(),
    };
    let body = serde_json::to_string_pretty(&record).map_err(|err| err.to_string())?;
    fs::write(target.backup_dir.join(PREVIOUS_RECORD), body)
        .map_err(|err| format!("cannot write the rollback record: {err}"))
}

fn move_tree(tools: &UpdateTools, src: &Path, dest: &Path) -> Result<(), String> {
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(EXDEV) => {
            tools.copy_tree(src, dest)?;
            remove_path(src)
        }
        Err(err) => Err(format!(
            "cannot move {} to {}: {err}",
            src.display(),
            dest.display()
        )),
    }
}

pub(crate) fn remove_path(path: &Path) -> Result<(), String> {
    let result = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => Err(err),
    };
    result.map_err(|err| format!("cannot remove {}: {err}", path.display()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
