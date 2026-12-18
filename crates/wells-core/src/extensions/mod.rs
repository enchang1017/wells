//! Sandboxed extensions: manifests, content-hash approvals, `sandbox-exec` profiles, the
//! newline-delimited JSON protocol and supervised child processes (F48, ADR-0035).

mod approvals;
mod catalog;
mod host;
mod launch;
mod manifest;
mod messages;
mod paths;
mod permissions;
mod process;
mod report;
mod sandbox;
mod supervisor;
mod tree;
mod view;

#[cfg(test)]
mod tests;

pub use approvals::{
    APPROVALS_VERSION, ApprovalFile, ApprovalRecord, ApprovalState, ApprovalStore,
    evaluate_approval, new_record, now_ms, short_hash,
};
pub use catalog::{
    Catalog, DiscoveredExtension, LoadedExtension, MAX_EXTENSIONS, list_extension_dirs,
    load_extension,
};
pub use host::{ExtensionHost, HostConfig, StatusFile};
pub use launch::{LaunchContext, prepare_launch};
pub use manifest::{
    ActionDecl, CURRENT_MANIFEST_VERSION, EntryPoint, MANIFEST_FILE, MAX_MANIFEST_BYTES, Manifest,
    PanelDecl, PanelDock, parse_manifest, validate_manifest, validate_name,
};
pub use messages::{
    Inbound, ItemStatus, MAX_ITEMS, MAX_LINE_BYTES, Outbound, PROTOCOL_VERSION, PanelItem,
    PanelUpdate, RateLimiter, encode_outbound, parse_inbound,
};
pub use paths::{
    ENV_WELLS_EXTENSIONS_DIR, ExtensionPaths, resolve_extensions_dir,
    resolve_extensions_dir_with_env,
};
pub use permissions::{FileGrants, PermissionKind, Permissions, STATE_SCOPES, validate_grant_path};
pub use process::{
    ChildHandle, LaunchSpec, MAX_LOG_BYTES_PER_RUN, ReaderEvent, read_lines, spawn_child,
};
pub use report::{InstalledReport, installed_report};
pub use sandbox::{
    SANDBOX_EXEC, SandboxPlan, check_sandbox_exec, render_profile, resolve_grant_path, sbpl_string,
};
pub use supervisor::{
    PanelContent, Phase, RuntimeSnapshot, Supervisor, SupervisorConfig, SupervisorSpec,
    restart_delay,
};
pub use tree::{
    MAX_TREE_BYTES, MAX_TREE_FILES, TreeDigest, copy_tree, digest_tree, fingerprint_tree,
    list_tree, read_shebang,
};
pub use view::{ExtensionStatus, ExtensionView, approval_for, build_view, derive_status};
