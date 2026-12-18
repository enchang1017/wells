use std::fs;
use std::path::PathBuf;

use super::approvals::{ApprovalState, ApprovalStore, evaluate_approval};
use super::catalog::load_extension;
use super::paths::ExtensionPaths;
use super::process::LaunchSpec;
use super::sandbox::{SandboxPlan, check_sandbox_exec, render_profile};
use super::tree::{copy_tree, read_shebang};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchContext {
    pub name: String,
    pub paths: ExtensionPaths,
    pub sandbox_exec: PathBuf,
    pub home: Option<PathBuf>,
}

pub fn prepare_launch(context: &LaunchContext) -> Result<LaunchSpec, String> {
    check_sandbox_exec(&context.sandbox_exec)?;
    let name = context.name.as_str();
    let paths = &context.paths;
    let source = paths
        .source_dir(name)
        .ok_or("no extensions folder is configured")?;
    let snapshot = paths.snapshot_dir(name);
    copy_tree(&source, &snapshot)?;
    let loaded = load_extension(&snapshot, name)?;
    let approvals = ApprovalStore::new(paths.approvals_file()).load()?;
    let record = match evaluate_approval(
        &loaded.manifest,
        &loaded.digest.hash,
        approvals.extensions.get(name),
    ) {
        ApprovalState::Approved(record) => record,
        ApprovalState::Unapproved => return Err("extension is not approved".to_owned()),
        ApprovalState::NeedsReapproval(reason) => return Err(reason),
    };
    let data = paths.data_dir(name);
    let tmp = data.join("tmp");
    fs::create_dir_all(&tmp).map_err(|err| format!("cannot create {}: {err}", tmp.display()))?;
    let entry = snapshot.join(&loaded.manifest.entry.path);
    let plan = SandboxPlan::resolve(
        &snapshot,
        &data,
        &entry,
        read_shebang(&entry),
        &record.granted,
        context.home.as_deref(),
    )?;
    Ok(LaunchSpec {
        sandbox_exec: context.sandbox_exec.clone(),
        profile: render_profile(&plan),
        program: plan.entry.clone(),
        args: loaded.manifest.entry.args.clone(),
        cwd: plan.data_dir.clone(),
        env: sandbox_env(name, &plan),
        log_path: paths.log_file(name),
    })
}

fn sandbox_env(name: &str, plan: &SandboxPlan) -> Vec<(String, String)> {
    let data = plan.data_dir.to_string_lossy().into_owned();
    vec![
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("HOME".to_owned(), data.clone()),
        ("TMPDIR".to_owned(), format!("{data}/tmp")),
        ("LANG".to_owned(), "en_US.UTF-8".to_owned()),
        ("WELLS_EXTENSION".to_owned(), name.to_owned()),
        ("WELLS_EXTENSION_DATA".to_owned(), data),
    ]
}
