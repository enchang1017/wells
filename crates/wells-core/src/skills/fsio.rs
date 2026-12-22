use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::tree::safe_relative;

static SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write_atomic(path: &Path, bytes: &[u8], executable: bool) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent folder", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{name}.tmp-{}-{seq}", std::process::id()));
    let mode = if executable { 0o755 } else { 0o644 };
    let result = write_temp(&temp, bytes, mode).and_then(|()| {
        fs::set_permissions(&temp, fs::Permissions::from_mode(mode))?;
        fs::rename(&temp, path)
    });
    result.map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("cannot write {}: {err}", path.display())
    })
}

fn write_temp(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(crate) fn contained_path(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    safe_relative(rel)?;
    let mut current = dir.to_path_buf();
    for component in Path::new(rel).components() {
        let Component::Normal(part) = component else {
            return Err(format!("refusing path {rel:?}"));
        };
        current.push(part);
        if let Ok(meta) = fs::symlink_metadata(&current)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "refusing to write through symlink {}",
                current.display()
            ));
        }
    }
    Ok(current)
}

pub(crate) fn remove_file_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot remove {}: {err}", path.display())),
    }
}

pub(crate) fn prune_empty_dirs(dir: &Path, stop_at: &Path) {
    let mut current = Some(dir.to_path_buf());
    while let Some(path) = current {
        if !path.starts_with(stop_at) || path == stop_at {
            return;
        }
        if fs::remove_dir(&path).is_err() {
            return;
        }
        current = path.parent().map(Path::to_path_buf);
    }
}

pub(crate) fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|err| format!("cannot create {}: {err}", to.display()))?;
    let entries =
        fs::read_dir(from).map_err(|err| format!("cannot read {}: {err}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("cannot read {}: {err}", from.display()))?;
        let meta = fs::symlink_metadata(entry.path())
            .map_err(|err| format!("cannot inspect {}: {err}", entry.path().display()))?;
        let dest = to.join(entry.file_name());
        if meta.is_dir() {
            copy_tree(&entry.path(), &dest)?;
        } else if meta.is_file() {
            fs::copy(entry.path(), &dest)
                .map_err(|err| format!("cannot back up {}: {err}", entry.path().display()))?;
        }
    }
    Ok(())
}
