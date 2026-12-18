use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::osc_recovery::Sha256Hasher;

pub const MAX_TREE_FILES: usize = 512;
pub const MAX_TREE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TREE_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFile {
    pub relative: String,
    pub path: PathBuf,
    pub size: u64,
    pub executable: bool,
    pub mtime_ns: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeDigest {
    pub hash: String,
    pub files: usize,
    pub bytes: u64,
}

pub fn list_tree(root: &Path) -> Result<Vec<TreeFile>, String> {
    let mut files = Vec::new();
    let mut total = 0u64;
    walk(root, root, 0, &mut files, &mut total)?;
    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(files)
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    files: &mut Vec<TreeFile>,
    total: &mut u64,
) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH {
        return Err(format!(
            "folder nesting is deeper than {MAX_TREE_DEPTH} levels"
        ));
    }
    let entries =
        fs::read_dir(dir).map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| format!("cannot inspect {}: {err}", path.display()))?;
        let kind = meta.file_type();
        if kind.is_dir() {
            walk(root, &path, depth + 1, files, total)?;
        } else if kind.is_file() {
            *total += meta.len();
            files.push(tree_file(root, path, &meta)?);
            check_limits(files.len(), *total)?;
        } else {
            return Err(format!(
                "{} is a symlink or special file; extensions may only contain regular files",
                relative_of(root, &path)
            ));
        }
    }
    Ok(())
}

fn check_limits(count: usize, total: u64) -> Result<(), String> {
    if count > MAX_TREE_FILES {
        return Err(format!("extension has more than {MAX_TREE_FILES} files"));
    }
    if total > MAX_TREE_BYTES {
        return Err(format!(
            "extension is larger than {} MiB",
            MAX_TREE_BYTES / 1024 / 1024
        ));
    }
    Ok(())
}

fn relative_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn tree_file(root: &Path, path: PathBuf, meta: &fs::Metadata) -> Result<TreeFile, String> {
    let relative = relative_of(root, &path);
    if relative.chars().any(char::is_control) {
        return Err(format!(
            "file name {relative:?} contains control characters"
        ));
    }
    Ok(TreeFile {
        relative,
        path,
        size: meta.len(),
        executable: meta.permissions().mode() & 0o111 != 0,
        mtime_ns: i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
    })
}

pub fn fingerprint_tree(root: &Path) -> Result<String, String> {
    let files = list_tree(root)?;
    let mut hasher = Sha256Hasher::new();
    for file in &files {
        hasher.update(file.relative.as_bytes());
        hasher.update(&[0]);
        hasher.update(format!("{}:{}:{}", file.size, file.executable, file.mtime_ns).as_bytes());
        hasher.update(&[0]);
    }
    Ok(hasher.finalize_hex())
}

pub fn digest_tree(root: &Path) -> Result<TreeDigest, String> {
    let files = list_tree(root)?;
    let mut hasher = Sha256Hasher::new();
    let mut bytes = 0u64;
    for file in &files {
        let content =
            fs::read(&file.path).map_err(|err| format!("cannot read {}: {err}", file.relative))?;
        bytes += content.len() as u64;
        if bytes > MAX_TREE_BYTES {
            return Err(format!(
                "extension is larger than {} MiB",
                MAX_TREE_BYTES / 1024 / 1024
            ));
        }
        hasher.update(file.relative.as_bytes());
        hasher.update(&[0, u8::from(file.executable)]);
        hasher.update(&(content.len() as u64).to_be_bytes());
        hasher.update(&content);
    }
    Ok(TreeDigest {
        hash: format!("sha256:{}", hasher.finalize_hex()),
        files: files.len(),
        bytes,
    })
}

pub fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    let files = list_tree(src)?;
    if dst.exists() {
        fs::remove_dir_all(dst).map_err(|err| format!("cannot clear {}: {err}", dst.display()))?;
    }
    fs::create_dir_all(dst).map_err(|err| format!("cannot create {}: {err}", dst.display()))?;
    for file in &files {
        let target = dst.join(&file.relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        }
        fs::copy(&file.path, &target)
            .map_err(|err| format!("cannot copy {}: {err}", file.relative))?;
        let mode = if file.executable { 0o500 } else { 0o400 };
        fs::set_permissions(&target, fs::Permissions::from_mode(mode))
            .map_err(|err| format!("cannot protect {}: {err}", file.relative))?;
    }
    Ok(())
}

pub fn read_shebang(path: &Path) -> Option<PathBuf> {
    let content = fs::read(path).ok()?;
    let first = content.split(|b| *b == b'\n').next()?;
    let line = std::str::from_utf8(first.strip_prefix(b"#!")?).ok()?;
    let interpreter = line.split_whitespace().next()?;
    interpreter
        .starts_with('/')
        .then(|| PathBuf::from(interpreter))
}
