//! Customizable layout profiles: built-in and user layouts made of named dock slots that hold
//! panel ids, persisted per user under `~/.config/wells/layouts/` with hot reload (F47,
//! ADR-0034).

mod actions;
mod builtin;
mod controller;
mod model;
mod panels;
mod store;

#[cfg(test)]
mod tests;

pub use actions::{is_layout_action, needs_parameters, run_layout_action};
pub use builtin::{
    BUILTIN_DEFAULT, BUILTIN_FOCUS, BUILTIN_REVIEW, builtin, builtin_profiles, default_profile,
};
pub use controller::{LayoutChange, LayoutProfiles, ProfileSummary, ReloadOutcome};
pub use model::{
    DockConfig, DockSlot, Docks, LAYOUT_PROFILE_VERSION, LayoutProfile, ParsedProfile,
    parse_profile, validate_profile_name,
};
pub use panels::{
    BUILTIN_PANEL_IDS, PANEL_AGENTS, PANEL_DEVTOOLS, PANEL_INBOX, PANEL_INSPECTOR, PANEL_OUTPUT,
    PANEL_QUICK_REPLY, PANEL_RADAR, PANEL_SPACES, PANEL_TEAMS, PanelRegistry, PanelSpec,
    RETIRED_PANEL_IDS, validate_panel_id,
};
pub use store::{
    DirScan, ENV_WELLS_LAYOUTS_DIR, ProfileStore, ScanDelta, UserEntry, resolve_layouts_dir,
    resolve_layouts_dir_with_env, scan_dir, slugify,
};
