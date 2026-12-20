//! Herdr import actions (F51, ADR-0045). Apply and rollback only open the in-app confirm; they
//! never write from `wells desktop run`.

use super::{ActionContext, NO_PARAMS, RawActionSpec, ShortcutAction};

const fn spec(
    id: &'static str,
    action: ShortcutAction,
    title: &'static str,
    description: &'static str,
) -> RawActionSpec {
    RawActionSpec {
        id,
        action,
        title,
        description,
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    }
}

pub(super) const MIGRATE_ACTION_SPECS: &[RawActionSpec] = &[
    spec(
        "migrate.herdr_preview",
        ShortcutAction::MigrateHerdrPreview,
        "Import from Herdr…",
        "Show what would be imported from Herdr (read-only plan)",
    ),
    spec(
        "migrate.herdr_apply",
        ShortcutAction::MigrateHerdrApply,
        "Apply Herdr Import",
        "Ask in the app to import the selected Herdr items; importing needs a Confirm click",
    ),
    spec(
        "migrate.rollback",
        ShortcutAction::MigrateRollback,
        "Undo Herdr Import",
        "Ask in the app to undo the last Herdr import; undoing needs a Confirm click",
    ),
];
