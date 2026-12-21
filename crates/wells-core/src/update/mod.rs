//! Local installs, updates and rollback for Wells.app and its CLI (F50, ADR-0041).

pub mod bundle;
pub mod flow;
pub mod install;
pub mod manifest;
pub mod settings;
pub mod status;
pub mod tools;

pub use bundle::{APP_NAME, BUNDLE_ID, BundleInfo, Signature, inspect_bundle};
pub use flow::{
    ENV_WELLS_APP_DIR, UpdateEnv, UpdateOutcome, UpdateRequest, resolve_app_path, run_update,
};
pub use install::{InstallReport, InstallTarget, PreviousRecord, rollback};
pub use manifest::{MANIFEST_FILE, ReleaseManifest, parse_manifest};
pub use settings::{
    DEFAULT_FEED, FeedLocation, UPDATE_SETTINGS_FILE, UpdateSettings, load_update_settings,
    parse_feed, save_update_settings,
};
pub use status::{InstallStatus, install_status};
pub use tools::UpdateTools;
