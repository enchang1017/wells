use std::path::Path;

use super::run::{ReviewOptions, RunError, run_bounded};

pub const PATCH_MAX_LINES: usize = 3000;
pub const PATCH_MAX_BYTES: usize = 2 * 1024 * 1024;
const UNSAFE_HEADERS: &[&str] = &[
    "new file mode",
    "deleted file mode",
    "rename from",
    "copy from",
    "old mode",
    "Binary files",
    "GIT binary patch",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<String>,
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PatchFile {
    pub path: String,
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
    pub hidden_hunks: usize,
    pub binary: bool,
    pub exact: bool,
}

impl PatchFile {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty() && !self.binary
    }

    /// Whether single hunks can be applied to the index (plain modification, exact text).
    #[must_use]
    pub fn can_stage_hunks(&self) -> bool {
        let has_files = self.header.iter().any(|l| l.starts_with("--- "))
            && self.header.iter().any(|l| l.starts_with("+++ "));
        let unsafe_header = self
            .header
            .iter()
            .any(|line| UNSAFE_HEADERS.iter().any(|h| line.starts_with(h)));
        self.exact && !self.binary && has_files && !unsafe_header && !self.hunks.is_empty()
    }

    /// The file header plus hunk `index` as a patch for `git apply`.
    #[must_use]
    pub fn hunk_patch(&self, index: usize) -> Option<String> {
        if !self.can_stage_hunks() {
            return None;
        }
        let hunk = self.hunks.get(index)?;
        let mut patch = String::new();
        for line in self.header.iter().chain([&hunk.header]).chain(&hunk.lines) {
            patch.push_str(line);
            patch.push('\n');
        }
        Some(patch)
    }
}

fn start_hunk(file: &mut PatchFile, line: &str, kept_lines: &mut usize, max_lines: usize) -> bool {
    if *kept_lines >= max_lines {
        file.hidden_hunks += 1;
        return false;
    }
    file.hunks.push(Hunk {
        header: line.to_owned(),
        lines: Vec::new(),
        added: 0,
        removed: 0,
    });
    *kept_lines += 1;
    true
}

fn push_hunk_line(file: &mut PatchFile, line: &str, kept_lines: &mut usize) {
    if let Some(hunk) = file.hunks.last_mut() {
        hunk.added += usize::from(line.starts_with('+'));
        hunk.removed += usize::from(line.starts_with('-'));
        hunk.lines.push(line.to_owned());
        *kept_lines += 1;
    }
}

/// Parses the unified diff of one file into its header and hunks, keeping whole hunks
/// until `max_lines` lines are shown. `exact` is false when the output was capped or not UTF-8.
#[must_use]
pub fn parse_patch(raw: &[u8], path: &str, complete: bool, max_lines: usize) -> PatchFile {
    let utf8 = std::str::from_utf8(raw).is_ok();
    let text = String::from_utf8_lossy(raw);
    let mut file = PatchFile {
        path: path.to_owned(),
        exact: complete && utf8,
        ..PatchFile::default()
    };
    let mut kept_lines = 0;
    let mut in_hunk = false;
    let mut keeping = true;
    let body = text.strip_suffix('\n').unwrap_or(&text);
    for line in body.split('\n').filter(|_| !body.is_empty()) {
        if line.starts_with("diff --git") && !file.header.is_empty() {
            file.exact = false;
            break;
        }
        if line.starts_with("@@") {
            in_hunk = true;
            keeping = start_hunk(&mut file, line, &mut kept_lines, max_lines);
        } else if !in_hunk {
            file.binary |= line.starts_with("Binary files") || line.starts_with("GIT binary");
            file.header.push(line.to_owned());
        } else if keeping {
            push_hunk_line(&mut file, line, &mut kept_lines);
        }
    }
    file
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchSource {
    Unstaged,
    Staged,
    Untracked,
    Commit(String),
    Range(String),
}

const DIFF_FLAGS: [&str; 5] = [
    "--no-color",
    "--no-ext-diff",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--no-relative",
];

/// `git` arguments producing the diff of `path` from `source`.
#[must_use]
pub fn patch_args(source: &PatchSource, path: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    match source {
        PatchSource::Unstaged => args.push("diff".into()),
        PatchSource::Staged => args.extend(["diff".into(), "--cached".into()]),
        PatchSource::Untracked => args.extend(["diff".into(), "--no-index".into()]),
        PatchSource::Commit(sha) => {
            args.extend(["show", "--format=", "--diff-merges=first-parent", sha].map(str::to_owned))
        }
        PatchSource::Range(range) => args.extend(["diff".to_owned(), range.clone()]),
    }
    args.extend(DIFF_FLAGS.iter().map(|flag| (*flag).to_owned()));
    if *source == PatchSource::Untracked {
        args.retain(|arg| arg != "--no-relative");
        args.extend(["--", "/dev/null", path].map(str::to_owned));
    } else {
        args.extend(["--", path].map(str::to_owned));
    }
    args
}

/// Loads the diff of one file for the workbench. Blocking.
pub fn load_patch(
    root: &Path,
    source: &PatchSource,
    path: &str,
    options: &ReviewOptions,
) -> Result<PatchFile, String> {
    let args = patch_args(source, path);
    let mut command = options.git_command(root);
    command.args(&args);
    let untracked = *source == PatchSource::Untracked;
    match run_bounded(command, options.git_timeout, PATCH_MAX_BYTES) {
        Ok(out) if out.status.success() || (untracked && out.status.code() == Some(1)) => Ok(
            parse_patch(&out.stdout, path, !out.overflow, PATCH_MAX_LINES),
        ),
        Ok(out) => Err(out.first_error_line()),
        Err(RunError::NotFound) => Err("git is not installed or not on PATH".to_owned()),
        Err(RunError::TimedOut(after)) => Err(format!(
            "the diff of {path} took longer than {}s",
            after.as_secs()
        )),
        Err(RunError::Failed(message)) => Err(message),
    }
}
