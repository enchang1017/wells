//! Read-only import from Herdr into Wells with a journaled, reversible apply (F51, ADR-0045).

mod app_settings;
mod apply;
mod core_config;
mod journal;
mod json_target;
mod keys;
mod layout_port;
mod paths;
mod plan;
mod rollback;
mod spaces;
mod template_map;

#[cfg(test)]
mod tests_apply;
#[cfg(test)]
mod tests_mapping;

pub use apply::{ApplyOptions, ApplyReport, FailedItem, SkippedItem, apply_plan};
pub use journal::{Journal, JournalEntry, latest_active_journal, migrate_dir};
pub use keys::{herdr_chord_to_wells, mapped_wells_actions};
pub use layout_port::{DaemonLayoutPort, LayoutPort, LayoutView, LayoutWrite, read_layout_view};
pub use paths::{
    ENV_HERDR_APP_HOME, ENV_WELLS_HERDR_APP_DIR, ENV_WELLS_HERDR_CORE_DIR,
    ENV_WELLS_HERDR_SPACES_JSON, HerdrSources, MigrateEnv, WellsTargets,
};
pub use plan::{
    Change, Group, ItemStatus, JsonTarget, LIVE_TERMINALS_NOTE, Plan, PlanItem, build_plan,
};
pub use rollback::{KeptItem, RollbackReport, rollback_last};
pub use spaces::{HerdrSpace, parse_herdr_spaces};
