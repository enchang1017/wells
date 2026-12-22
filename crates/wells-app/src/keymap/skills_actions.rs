use super::{ActionContext, ActionParamSpec, NO_PARAMS, RawActionSpec, ShortcutAction};

const WORKFLOW_PARAMS: &[ActionParamSpec] = &[
    ActionParamSpec {
        name: "name",
        kind: "string",
        description: "Workflow to select, e.g. wells-write-review",
        required: false,
    },
    ActionParamSpec {
        name: "input.*",
        kind: "string",
        description: "Prefilled workflow input, e.g. input.task=Add retry",
        required: false,
    },
];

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

pub(super) const SKILLS_ACTION_SPECS: &[RawActionSpec] = &[
    spec(
        "skills.open",
        ShortcutAction::SkillsOpen,
        "Open Skills Settings",
        "Show built-in, personal and project skills and where they are synced",
    ),
    spec(
        "skills.sync_preview",
        ShortcutAction::SkillsSyncPreview,
        "Preview Skill Sync",
        "Show what a skill sync would write or remove (read-only plan)",
    ),
    spec(
        "skills.sync",
        ShortcutAction::SkillsSync,
        "Sync Skills…",
        "Ask in the app to sync skills; writing needs a Sync now click",
    ),
    RawActionSpec {
        params: WORKFLOW_PARAMS,
        ..spec(
            "workflow.open",
            ShortcutAction::WorkflowOpen,
            "Start Workflow…",
            "Open the launcher in Workflow mode, optionally prefilled; starting needs a Start click",
        )
    },
];
