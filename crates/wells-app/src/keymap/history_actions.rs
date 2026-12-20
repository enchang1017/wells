//! Provider history actions (F59, ADR-0043). `history.resume` only selects the session and
//! opens the in-app confirm; it never starts an agent from `wells desktop run`.

use super::{ActionContext, ActionParamSpec, NO_PARAMS, RawActionSpec, ShortcutAction};

const fn param(name: &'static str, description: &'static str, required: bool) -> ActionParamSpec {
    ActionParamSpec {
        name,
        kind: "string",
        description,
        required,
    }
}

const PARAM_OPEN: &[ActionParamSpec] = &[param("query", "Text to search for", false)];
const PARAM_IMPORT: &[ActionParamSpec] = &[
    param("provider", "claude or codex", true),
    ActionParamSpec {
        name: "enabled",
        kind: "bool",
        description: "false to stop importing; defaults to true",
        required: false,
    },
];
const PARAM_RESUME: &[ActionParamSpec] = &[
    param("provider", "claude or codex", true),
    param("id", "The provider's original session id", true),
];

pub(super) const HISTORY_ACTION_SPECS: &[RawActionSpec] = &[
    RawActionSpec {
        id: "history.open",
        action: ShortcutAction::HistoryOpen,
        title: "Open History: All Sources",
        description: "Wells sessions merged with imported Claude Code and Codex history",
        context: ActionContext::Global,
        params: PARAM_OPEN,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "history.import_enable",
        action: ShortcutAction::HistoryImportEnable,
        title: "Import Provider History",
        description: "Opt in to reading a provider's local history (read-only, index only)",
        context: ActionContext::Global,
        params: PARAM_IMPORT,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "history.forget",
        action: ShortcutAction::HistoryForget,
        title: "Forget Imported History",
        description: "Delete the imported history index and turn every source off",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "history.resume",
        action: ShortcutAction::HistoryResume,
        title: "Resume From History",
        description: "Select a history session and ask to confirm resuming it in its folder",
        context: ActionContext::Global,
        params: PARAM_RESUME,
        default_chord: None,
        default_aliases: &[],
    },
];
