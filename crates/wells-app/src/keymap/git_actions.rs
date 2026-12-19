//! Git workbench actions (F66, ADR-0039). Remote writes (`git.push`, `git.create_pr`) and
//! destructive ones only open the in-app confirm; they never run from `wells desktop run`.

use super::{ActionContext, ActionParamSpec, NO_PARAMS, RawActionSpec, ShortcutAction};

const PARAM_FILE: &[ActionParamSpec] = &[ActionParamSpec {
    name: "file",
    kind: "string",
    description: "Changed file relative to the repository root; omit for every change",
    required: false,
}];
const PARAM_COMMIT: &[ActionParamSpec] = &[
    ActionParamSpec {
        name: "message",
        kind: "string",
        description: "Commit message (first line is the summary); defaults to the message box",
        required: false,
    },
    ActionParamSpec {
        name: "amend",
        kind: "bool",
        description: "true to amend the last commit",
        required: false,
    },
];
const PARAM_BRANCH: &[ActionParamSpec] = &[ActionParamSpec {
    name: "branch",
    kind: "string",
    description: "Local branch, or remote branch such as origin/feat to track",
    required: true,
}];
const PARAM_CREATE_BRANCH: &[ActionParamSpec] = &[
    ActionParamSpec {
        name: "name",
        kind: "string",
        description: "New branch name",
        required: true,
    },
    ActionParamSpec {
        name: "start",
        kind: "string",
        description: "Commit or branch to start from; defaults to HEAD",
        required: false,
    },
];
const PARAM_DELETE_BRANCH: &[ActionParamSpec] = &[ActionParamSpec {
    name: "name",
    kind: "string",
    description: "Local branch to delete (asks for confirmation in the app)",
    required: true,
}];
const PARAM_STASH_MESSAGE: &[ActionParamSpec] = &[ActionParamSpec {
    name: "message",
    kind: "string",
    description: "Stash message",
    required: false,
}];
const PARAM_STASH_INDEX: &[ActionParamSpec] = &[ActionParamSpec {
    name: "index",
    kind: "int",
    description: "Stash index (0 is the newest)",
    required: false,
}];

const fn spec(
    id: &'static str,
    action: ShortcutAction,
    title: &'static str,
    description: &'static str,
    params: &'static [ActionParamSpec],
) -> RawActionSpec {
    RawActionSpec {
        id,
        action,
        title,
        description,
        context: ActionContext::Workspace,
        params,
        default_chord: None,
        default_aliases: &[],
    }
}

pub(super) const GIT_ACTION_SPECS: &[RawActionSpec] = &[
    RawActionSpec {
        default_chord: Some("cmd+shift+g"),
        ..spec(
            "git.open_view",
            ShortcutAction::GitOpenView,
            "Open Git Workbench",
            "Show the full-page Git view (stage, commit, branches, history, stashes, push and PRs)",
            NO_PARAMS,
        )
    },
    spec(
        "git.stage",
        ShortcutAction::GitStage,
        "Stage",
        "Stage a changed file, or every change",
        PARAM_FILE,
    ),
    spec(
        "git.unstage",
        ShortcutAction::GitUnstage,
        "Unstage",
        "Unstage a file, or everything staged",
        PARAM_FILE,
    ),
    spec(
        "git.discard",
        ShortcutAction::GitDiscard,
        "Discard Changes",
        "Ask in the app to discard a file's (or all) unstaged changes",
        PARAM_FILE,
    ),
    spec(
        "git.commit",
        ShortcutAction::GitCommit,
        "Commit",
        "Commit the staged changes; hooks run, ⌘Enter in the message box",
        PARAM_COMMIT,
    ),
    spec(
        "git.switch_branch",
        ShortcutAction::GitSwitchBranch,
        "Switch Branch",
        "Switch to a branch; refuses when local changes would be overwritten",
        PARAM_BRANCH,
    ),
    spec(
        "git.create_branch",
        ShortcutAction::GitCreateBranch,
        "Create Branch",
        "Create a branch from HEAD or a commit and switch to it",
        PARAM_CREATE_BRANCH,
    ),
    spec(
        "git.delete_branch",
        ShortcutAction::GitDeleteBranch,
        "Delete Branch",
        "Ask in the app to delete a local branch (git branch -d)",
        PARAM_DELETE_BRANCH,
    ),
    spec(
        "git.stash",
        ShortcutAction::GitStash,
        "Stash Changes",
        "Stash all changes, untracked files included",
        PARAM_STASH_MESSAGE,
    ),
    spec(
        "git.stash_apply",
        ShortcutAction::GitStashApply,
        "Apply Stash",
        "Apply a stash and keep it",
        PARAM_STASH_INDEX,
    ),
    spec(
        "git.stash_pop",
        ShortcutAction::GitStashPop,
        "Pop Stash",
        "Apply a stash and drop it",
        PARAM_STASH_INDEX,
    ),
    spec(
        "git.stash_drop",
        ShortcutAction::GitStashDrop,
        "Drop Stash",
        "Ask in the app to drop a stash",
        PARAM_STASH_INDEX,
    ),
    spec(
        "git.fetch",
        ShortcutAction::GitFetch,
        "Fetch",
        "git fetch with the user's credentials (never prompts)",
        NO_PARAMS,
    ),
    spec(
        "git.pull",
        ShortcutAction::GitPull,
        "Pull",
        "git pull --ff-only; explains when it cannot fast-forward",
        NO_PARAMS,
    ),
    spec(
        "git.push",
        ShortcutAction::GitPush,
        "Push",
        "Open the push preview; pushing needs a Confirm click in the app (never forces)",
        NO_PARAMS,
    ),
    spec(
        "git.create_pr",
        ShortcutAction::GitCreatePr,
        "Create Pull Request",
        "Open the PR/MR form for gh or glab; creating needs a Confirm click in the app",
        NO_PARAMS,
    ),
];
