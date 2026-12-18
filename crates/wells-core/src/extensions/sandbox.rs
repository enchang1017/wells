use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::permissions::{Permissions, validate_grant_path};

pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

const SYSTEM_READ_SUBPATHS: &[&str] = &[
    "/System",
    "/usr/lib",
    "/usr/share",
    "/bin",
    "/usr/bin",
    "/private/var/db/dyld",
    "/Library/Apple",
];
const SYSTEM_READ_LITERALS: &[&str] = &["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"];
const SHELLS: &[&str] = &["/bin/sh", "/bin/bash", "/bin/zsh", "/bin/dash"];
const NETWORK_READ_LITERALS: &[&str] = &[
    "/private/etc/hosts",
    "/private/etc/resolv.conf",
    "/private/etc/services",
    "/private/var/run/resolv.conf",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPlan {
    pub code_dir: PathBuf,
    pub data_dir: PathBuf,
    pub entry: PathBuf,
    pub interpreter: Option<PathBuf>,
    pub network: bool,
    pub process: bool,
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
}

impl SandboxPlan {
    pub fn resolve(
        code_dir: &Path,
        data_dir: &Path,
        entry: &Path,
        interpreter: Option<PathBuf>,
        granted: &Permissions,
        home: Option<&Path>,
    ) -> Result<Self, String> {
        let resolve_all = |paths: &[String]| -> Result<Vec<PathBuf>, String> {
            paths
                .iter()
                .map(|raw| resolve_grant_path(raw, home))
                .collect()
        };
        Ok(Self {
            code_dir: canonical_or_self(code_dir),
            data_dir: canonical_or_self(data_dir),
            entry: canonical_or_self(entry),
            interpreter,
            network: granted.network,
            process: granted.process,
            read: resolve_all(&granted.files.read)?,
            write: resolve_all(&granted.files.write)?,
        })
    }
}

pub fn resolve_grant_path(raw: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    validate_grant_path(raw)?;
    let expanded = if raw == "~" || raw.starts_with("~/") {
        let home = home.ok_or_else(|| format!("cannot expand `{raw}`: HOME is not set"))?;
        home.join(raw.trim_start_matches('~').trim_start_matches('/'))
    } else {
        PathBuf::from(raw)
    };
    Ok(canonical_or_self(&expanded))
}

fn canonical_or_self(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    let mut missing = Vec::new();
    let mut cursor = path.to_path_buf();
    while let Some(parent) = cursor.parent().map(Path::to_path_buf) {
        if let Some(name) = cursor.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(real) = parent.canonicalize() {
            return missing.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        cursor = parent;
    }
    path.to_path_buf()
}

#[must_use]
pub fn sbpl_string(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for c in raw.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn filters(kind: &str, paths: impl IntoIterator<Item = PathBuf>) -> String {
    paths
        .into_iter()
        .map(|path| format!(" ({kind} {})", sbpl_string(&path)))
        .collect()
}

fn strs(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

#[must_use]
pub fn render_profile(plan: &SandboxPlan) -> String {
    let mut out = String::from("(version 1)\n(deny default)\n");
    out.push_str("(allow file-read-metadata)\n");
    out.push_str("(allow file-read-data (literal \"/\"))\n");
    let _ = writeln!(
        out,
        "(allow file-read*{}{})",
        filters("subpath", strs(SYSTEM_READ_SUBPATHS)),
        filters("literal", strs(SYSTEM_READ_LITERALS))
    );
    out.push_str("(allow file-write-data (literal \"/dev/null\"))\n");
    out.push_str("(allow sysctl-read)\n(allow signal (target self))\n");
    let _ = writeln!(
        out,
        "(allow file-read* (subpath {}))",
        sbpl_string(&plan.code_dir)
    );
    let _ = writeln!(
        out,
        "(allow file-read* file-write* (subpath {}))",
        sbpl_string(&plan.data_dir)
    );
    out.push_str(&exec_rules(plan));
    out.push_str(&network_rules(plan));
    out.push_str(&file_rules(plan));
    out
}

fn exec_rules(plan: &SandboxPlan) -> String {
    if plan.process {
        return "(allow process-fork)\n(allow process-exec*)\n(allow signal (target same-sandbox))\n"
            .to_owned();
    }
    let mut allowed = vec![plan.entry.clone()];
    allowed.extend(strs(SHELLS));
    if let Some(interpreter) = &plan.interpreter {
        allowed.push(interpreter.clone());
    }
    format!("(allow process-exec{})\n", filters("literal", allowed))
}

fn network_rules(plan: &SandboxPlan) -> String {
    if !plan.network {
        return String::new();
    }
    format!(
        "(allow system-socket)\n(allow network-outbound (remote ip))\n(allow network-bind (local ip))\n(allow network-inbound (local ip))\n(allow mach-lookup (global-name \"com.apple.dnssd.service\"))\n(allow file-read*{})\n",
        filters("literal", strs(NETWORK_READ_LITERALS))
    )
}

fn file_rules(plan: &SandboxPlan) -> String {
    let mut out = String::new();
    if !plan.read.is_empty() {
        let _ = writeln!(
            out,
            "(allow file-read*{})",
            filters("subpath", plan.read.clone())
        );
    }
    if !plan.write.is_empty() {
        let _ = writeln!(
            out,
            "(allow file-read* file-write*{})",
            filters("subpath", plan.write.clone())
        );
    }
    out
}

pub fn check_sandbox_exec(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).map_err(|_| {
        format!(
            "{} is unavailable; refusing to run extensions without a sandbox",
            path.display()
        )
    })?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(format!(
            "{} is not executable; refusing to run extensions without a sandbox",
            path.display()
        ));
    }
    Ok(())
}
