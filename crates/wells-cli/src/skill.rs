use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use serde_json::{Value, json};

use crate::hooks::write_file_atomically;

/// Built-in cross-agent orchestration skill embedded directly in the `wells` binary.
pub const EMBEDDED_SKILL_MD: &str = include_str!("../assets/SKILL.md");

/// Subdirectory name created inside each skill root (`<root>/wells/SKILL.md`).
pub const SKILL_DIR_NAME: &str = "wells";

/// Canonical filename for an Agent Skill specification.
pub const SKILL_FILE_NAME: &str = "SKILL.md";

/// Supported coding-agent skill installation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SkillTarget {
    /// Shared agent skills directory (`$HOME/.agents/skills/wells/SKILL.md`).
    Agents,
    /// Claude Code skills directory (`$HOME/.claude/skills/wells/SKILL.md`).
    Claude,
    /// OpenAI Codex skills directory (`$HOME/.codex/skills/wells/SKILL.md`).
    Codex,
    /// Antigravity skills directory (`$HOME/.gemini/antigravity/skills/wells/SKILL.md`).
    Agy,
    /// All four standard coding-agent skill directories (`agents`, `claude`, `codex`, `agy`).
    All,
}

impl SkillTarget {
    /// Canonical lowercase target identifier.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::All => "all",
        }
    }

    /// Expands `All` into the four concrete agent targets in deterministic order.
    pub fn concrete_targets(self) -> Vec<SkillTarget> {
        match self {
            Self::All => vec![Self::Agents, Self::Claude, Self::Codex, Self::Agy],
            other => vec![other],
        }
    }

    /// Relative path under `$HOME` where this target stores skills.
    fn relative_skills_root(self) -> Option<&'static str> {
        match self {
            Self::Agents => Some(".agents/skills"),
            Self::Claude => Some(".claude/skills"),
            Self::Codex => Some(".codex/skills"),
            Self::Agy => Some(".gemini/antigravity/skills"),
            Self::All => None,
        }
    }
}

/// CLI subcommands under `wells skill`.
#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    /// Print the built-in `wells` Agent Skill (`SKILL.md`) verbatim to stdout.
    Print,

    /// Atomically install or update the `wells` skill (`<dir>/wells/SKILL.md`) for coding agents.
    Install {
        /// Target coding-agent skill directory (defaults to `all`).
        #[arg(long, value_enum, default_value_t = SkillTarget::All)]
        target: SkillTarget,

        /// Custom skills root directory (installs to `<DIR>/wells/SKILL.md`, overriding `--target`).
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,

        /// Preview changes without creating directories or writing files on disk.
        #[arg(long)]
        dry_run: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Check whether installed `wells` skill files are present and match this binary.
    Status {
        /// Target coding-agent skill directory to inspect (defaults to `all`).
        #[arg(long, value_enum, default_value_t = SkillTarget::All)]
        target: SkillTarget,

        /// Custom skills root directory to inspect (`<DIR>/wells/SKILL.md`, overriding `--target`).
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Concrete target label paired with its resolved `.../wells/SKILL.md` file path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSkillTarget {
    pub target: &'static str,
    pub path: PathBuf,
}

/// Per-target outcome of `wells skill install`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillInstallState {
    Installed,
    Updated,
    Unchanged,
}

impl SkillInstallState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
        }
    }
}

/// Detailed install result for a single skill target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillInstallEntry {
    pub target: &'static str,
    pub path: PathBuf,
    pub status: SkillInstallState,
    pub bytes: usize,
}

impl SkillInstallEntry {
    fn to_json(&self) -> Value {
        json!({
            "target": self.target,
            "path": self.path.to_string_lossy(),
            "status": self.status.as_str(),
            "bytes": self.bytes,
        })
    }
}

/// Per-target inspection status reported by `wells skill status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillStatusState {
    UpToDate,
    Outdated,
    Missing,
}

impl SkillStatusState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UpToDate => "up_to_date",
            Self::Outdated => "outdated",
            Self::Missing => "missing",
        }
    }
}

/// Detailed inspection entry for a single skill target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillStatusEntry {
    pub target: &'static str,
    pub path: PathBuf,
    pub status: SkillStatusState,
    pub bytes: Option<usize>,
}

impl SkillStatusEntry {
    fn to_json(&self) -> Value {
        json!({
            "target": self.target,
            "path": self.path.to_string_lossy(),
            "status": self.status.as_str(),
            "bytes": self.bytes,
        })
    }
}

/// Resolves target `.../wells/SKILL.md` paths from `--target`, optional `--dir`, and `$HOME`.
pub fn resolve_skill_targets(
    target: SkillTarget,
    dir: Option<&Path>,
    home: Option<&Path>,
) -> Result<Vec<ResolvedSkillTarget>, String> {
    if let Some(custom_dir) = dir {
        if custom_dir.as_os_str().is_empty() {
            return Err("custom skill directory (--dir) must not be empty".to_owned());
        }
        return Ok(vec![ResolvedSkillTarget {
            target: "custom",
            path: custom_dir.join(SKILL_DIR_NAME).join(SKILL_FILE_NAME),
        }]);
    }

    let home_dir = home.filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| {
        "cannot resolve default skill directory because $HOME is unset; pass --dir <PATH>"
            .to_owned()
    })?;

    let resolved = target
        .concrete_targets()
        .into_iter()
        .map(|concrete| {
            let rel = concrete
                .relative_skills_root()
                .expect("concrete skill target has relative root");
            ResolvedSkillTarget {
                target: concrete.as_str(),
                path: home_dir
                    .join(rel)
                    .join(SKILL_DIR_NAME)
                    .join(SKILL_FILE_NAME),
            }
        })
        .collect();
    Ok(resolved)
}

/// Installs (or dry-runs) the embedded `SKILL.md` to every resolved target atomically.
pub fn install_skill_targets(
    targets: &[ResolvedSkillTarget],
    dry_run: bool,
) -> Result<Vec<SkillInstallEntry>, String> {
    let expected = EMBEDDED_SKILL_MD.as_bytes();
    let mut entries = Vec::with_capacity(targets.len());

    for item in targets {
        let existing = match fs::read(&item.path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => {
                return Err(format!(
                    "failed to read existing skill file {}: {err}",
                    item.path.display()
                ));
            }
        };

        let status = match existing {
            None => SkillInstallState::Installed,
            Some(ref bytes) if bytes.as_slice() == expected => SkillInstallState::Unchanged,
            Some(_) => SkillInstallState::Updated,
        };

        if !dry_run && status != SkillInstallState::Unchanged {
            if let Some(parent) = item.path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|err| {
                    format!(
                        "failed to create skill directory {}: {err}",
                        parent.display()
                    )
                })?;
            }
            write_file_atomically(&item.path, expected)?;
        }

        entries.push(SkillInstallEntry {
            target: item.target,
            path: item.path.clone(),
            status,
            bytes: expected.len(),
        });
    }

    Ok(entries)
}

/// Inspects every resolved target path and compares it against the embedded `SKILL.md`.
pub fn check_skill_status(
    targets: &[ResolvedSkillTarget],
) -> Result<Vec<SkillStatusEntry>, String> {
    let expected = EMBEDDED_SKILL_MD.as_bytes();
    let mut entries = Vec::with_capacity(targets.len());

    for item in targets {
        let (status, bytes) = match fs::read(&item.path) {
            Ok(content) => {
                let len = content.len();
                if content.as_slice() == expected {
                    (SkillStatusState::UpToDate, Some(len))
                } else {
                    (SkillStatusState::Outdated, Some(len))
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => (SkillStatusState::Missing, None),
            Err(err) => {
                return Err(format!(
                    "failed to inspect skill file {}: {err}",
                    item.path.display()
                ));
            }
        };

        entries.push(SkillStatusEntry {
            target: item.target,
            path: item.path.clone(),
            status,
            bytes,
        });
    }

    Ok(entries)
}

/// CLI entrypoint for `wells skill <print|install|status>`.
pub fn run_skill_command(action: SkillCommand) -> ExitCode {
    match action {
        SkillCommand::Print => handle_skill_print(),
        SkillCommand::Install {
            target,
            dir,
            dry_run,
            json,
        } => handle_skill_install(target, dir, dry_run, json),
        SkillCommand::Status { target, dir, json } => handle_skill_status(target, dir, json),
    }
}

fn handle_skill_print() -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    if let Err(err) = stdout
        .write_all(EMBEDDED_SKILL_MD.as_bytes())
        .and_then(|()| stdout.flush())
    {
        if err.kind() == ErrorKind::BrokenPipe {
            return ExitCode::SUCCESS;
        }
        eprintln!("error: failed writing SKILL.md to stdout: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn handle_skill_install(
    target: SkillTarget,
    dir: Option<PathBuf>,
    dry_run: bool,
    as_json: bool,
) -> ExitCode {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let targets = match resolve_skill_targets(target, dir.as_deref(), home.as_deref()) {
        Ok(targets) => targets,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let entries = match install_skill_targets(&targets, dry_run) {
        Ok(entries) => entries,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        let json_entries: Vec<Value> = entries.iter().map(SkillInstallEntry::to_json).collect();
        let payload = json!({
            "dry_run": dry_run,
            "expected_bytes": EMBEDDED_SKILL_MD.len(),
            "results": json_entries,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("skill install JSON serialization")
        );
    } else {
        for entry in &entries {
            let prefix = if dry_run { "dry-run " } else { "" };
            println!(
                "[{prefix}{}] {} -> {} ({} bytes)",
                entry.status.as_str(),
                entry.target,
                entry.path.display(),
                entry.bytes
            );
        }
    }

    ExitCode::SUCCESS
}

fn handle_skill_status(target: SkillTarget, dir: Option<PathBuf>, as_json: bool) -> ExitCode {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let targets = match resolve_skill_targets(target, dir.as_deref(), home.as_deref()) {
        Ok(targets) => targets,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let entries = match check_skill_status(&targets) {
        Ok(entries) => entries,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        let json_entries: Vec<Value> = entries.iter().map(SkillStatusEntry::to_json).collect();
        let payload = json!({
            "expected_bytes": EMBEDDED_SKILL_MD.len(),
            "targets": json_entries,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("skill status JSON serialization")
        );
    } else {
        for entry in &entries {
            let size_label = match entry.bytes {
                Some(n) => format!("{n} bytes"),
                None => "not installed".to_owned(),
            };
            println!(
                "[{}] {} -> {} ({size_label})",
                entry.status.as_str(),
                entry.target,
                entry.path.display()
            );
        }
    }

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static UNIT_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = UNIT_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "wells-skill-unit-{label}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create unit temp dir");
        dir
    }

    #[test]
    fn embedded_skill_has_valid_frontmatter_and_core_commands() {
        assert!(
            EMBEDDED_SKILL_MD.starts_with("---\n"),
            "SKILL.md must begin with YAML frontmatter"
        );
        let rest = &EMBEDDED_SKILL_MD[4..];
        let closing = rest
            .find("\n---\n")
            .expect("SKILL.md must have closing frontmatter delimiter");
        let frontmatter = &rest[..closing];
        assert!(
            frontmatter.lines().any(|line| line.trim() == "name: wells"),
            "frontmatter must declare `name: wells`"
        );
        assert!(
            frontmatter
                .lines()
                .any(|line| line.trim_start().starts_with("description:")),
            "frontmatter must declare `description:`"
        );

        let required_commands = [
            "wells team create",
            "wells team spawn",
            "wells team status",
            "wells team msg",
            "wells team broadcast",
            "wells team handoff",
            "wells team promote",
            "wells team revive",
            "wells team up",
            "--worktree",
            "wells wait",
            "wells read",
            "wells send",
            "wells reply",
            "wells report --state needs_you",
            "wells attention",
            "wells session bind-hash",
            "wells history",
            "wells resume",
            "wells schema",
            "wells kill",
            "wells rm",
            "--json",
        ];
        for needle in required_commands {
            assert!(
                EMBEDDED_SKILL_MD.contains(needle),
                "embedded SKILL.md must document `{needle}`"
            );
        }
    }

    #[test]
    fn resolve_skill_targets_maps_all_standard_and_custom_paths() {
        let home = Path::new("/Users/tester");

        let all = resolve_skill_targets(SkillTarget::All, None, Some(home)).expect("resolve all");
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].target, "agents");
        assert_eq!(
            all[0].path,
            PathBuf::from("/Users/tester/.agents/skills/wells/SKILL.md")
        );
        assert_eq!(all[1].target, "claude");
        assert_eq!(
            all[1].path,
            PathBuf::from("/Users/tester/.claude/skills/wells/SKILL.md")
        );
        assert_eq!(all[2].target, "codex");
        assert_eq!(
            all[2].path,
            PathBuf::from("/Users/tester/.codex/skills/wells/SKILL.md")
        );
        assert_eq!(all[3].target, "agy");
        assert_eq!(
            all[3].path,
            PathBuf::from("/Users/tester/.gemini/antigravity/skills/wells/SKILL.md")
        );

        let single =
            resolve_skill_targets(SkillTarget::Claude, None, Some(home)).expect("resolve claude");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].target, "claude");
        assert_eq!(
            single[0].path,
            PathBuf::from("/Users/tester/.claude/skills/wells/SKILL.md")
        );

        let custom = resolve_skill_targets(
            SkillTarget::All,
            Some(Path::new("/tmp/custom-skills")),
            None,
        )
        .expect("custom --dir works even without $HOME");
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].target, "custom");
        assert_eq!(
            custom[0].path,
            PathBuf::from("/tmp/custom-skills/wells/SKILL.md")
        );

        assert!(resolve_skill_targets(SkillTarget::Agents, None, None).is_err());
        assert!(
            resolve_skill_targets(SkillTarget::Agents, Some(Path::new("")), Some(home)).is_err()
        );
    }

    #[test]
    fn install_status_dry_run_idempotency_and_outdated_detection() {
        let root = unique_temp_dir("lifecycle");
        let fake_home = root.join("home");
        let targets =
            resolve_skill_targets(SkillTarget::All, None, Some(&fake_home)).expect("targets");

        // 1. Initially all 4 targets are missing.
        let status_missing = check_skill_status(&targets).expect("check missing");
        assert_eq!(status_missing.len(), 4);
        assert!(
            status_missing
                .iter()
                .all(|e| e.status == SkillStatusState::Missing && e.bytes.is_none())
        );

        // 2. Dry run reports installed for all 4 targets without writing anything.
        let dry = install_skill_targets(&targets, true).expect("dry run install");
        assert_eq!(dry.len(), 4);
        assert!(dry.iter().all(|e| e.status == SkillInstallState::Installed));
        assert!(targets.iter().all(|t| !t.path.exists()));

        // 3. Real install writes all 4 files atomically.
        let installed = install_skill_targets(&targets, false).expect("real install");
        assert!(installed.iter().all(
            |e| e.status == SkillInstallState::Installed && e.bytes == EMBEDDED_SKILL_MD.len()
        ));
        for t in &targets {
            assert_eq!(
                fs::read_to_string(&t.path).expect("read installed skill"),
                EMBEDDED_SKILL_MD
            );
        }

        // 4. Status now reports up_to_date for all 4 targets.
        let status_ok = check_skill_status(&targets).expect("check up_to_date");
        assert!(status_ok.iter().all(|e| {
            e.status == SkillStatusState::UpToDate && e.bytes == Some(EMBEDDED_SKILL_MD.len())
        }));

        // 5. Re-installing is idempotent (unchanged).
        let second = install_skill_targets(&targets, false).expect("idempotent reinstall");
        assert!(
            second
                .iter()
                .all(|e| e.status == SkillInstallState::Unchanged)
        );

        // 6. Mutating one file makes status report outdated for that target only, and re-install updates it.
        fs::write(&targets[1].path, "# stale skill\n").expect("write stale skill");
        let status_stale = check_skill_status(&targets).expect("check outdated");
        assert_eq!(status_stale[0].status, SkillStatusState::UpToDate);
        assert_eq!(status_stale[1].status, SkillStatusState::Outdated);
        assert_eq!(status_stale[1].bytes, Some("# stale skill\n".len()));
        assert_eq!(status_stale[2].status, SkillStatusState::UpToDate);
        assert_eq!(status_stale[3].status, SkillStatusState::UpToDate);

        // Dry run detects would-update on index 1 and unchanged on others, without mutating disk.
        let dry_update = install_skill_targets(&targets, true).expect("dry run update");
        assert_eq!(dry_update[1].status, SkillInstallState::Updated);
        assert_eq!(
            fs::read_to_string(&targets[1].path).expect("still stale after dry-run"),
            "# stale skill\n"
        );

        let real_update = install_skill_targets(&targets, false).expect("real update");
        assert_eq!(real_update[0].status, SkillInstallState::Unchanged);
        assert_eq!(real_update[1].status, SkillInstallState::Updated);
        assert_eq!(real_update[2].status, SkillInstallState::Unchanged);
        assert_eq!(real_update[3].status, SkillInstallState::Unchanged);
        assert_eq!(
            fs::read_to_string(&targets[1].path).expect("updated skill"),
            EMBEDDED_SKILL_MD
        );

        let _ = fs::remove_dir_all(&root);
    }
}
