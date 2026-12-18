use super::approvals::ApprovalStore;
use super::catalog::Catalog;
use super::host::StatusFile;
use super::paths::ExtensionPaths;
use super::view::{ExtensionView, build_view};
use crate::pid::is_process_alive;
use crate::statefile::read_json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledReport {
    pub views: Vec<ExtensionView>,
    pub scan_error: Option<String>,
    pub approvals_error: Option<String>,
}

pub fn installed_report(paths: &ExtensionPaths) -> InstalledReport {
    let mut catalog = Catalog::default();
    let scan_error = catalog.refresh(paths.extensions_dir.as_deref()).err();
    let approvals = ApprovalStore::new(paths.approvals_file()).load();
    let views = catalog
        .entries()
        .map(|entry| {
            let fresh = build_view(entry, &approvals, None);
            let runtime = live_runtime(paths, &fresh);
            match runtime {
                Some(_) => build_view(entry, &approvals, runtime),
                None => fresh,
            }
        })
        .collect();
    InstalledReport {
        views,
        scan_error,
        approvals_error: approvals.err(),
    }
}

fn live_runtime(
    paths: &ExtensionPaths,
    fresh: &ExtensionView,
) -> Option<super::supervisor::RuntimeSnapshot> {
    if !fresh.status.is_approved() {
        return None;
    }
    let status: StatusFile = read_json(&paths.status_file(&fresh.name)).ok().flatten()?;
    let same_code = status.view.hash == fresh.hash;
    (same_code && is_process_alive(status.app_pid))
        .then_some(status.view.runtime)
        .flatten()
}
