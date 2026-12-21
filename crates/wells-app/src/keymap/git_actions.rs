//! Git workbench actions (F66, ADR-0039; graph view F67, ADR-0040). Remote writes and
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

const fn param(name: &'static str, description: &'static str, required: bool) -> ActionParamSpec {
    ActionParamSpec {
        name,
        kind: "string",
        description,
        required,
    }
}

const PARAM_SHA: &[ActionParamSpec] = &[param("sha", "Commit sha (full or a unique prefix)", true)];
const PARAM_TAG: &[ActionParamSpec] = &[
    param("name", "Tag name", true),
    param("sha", "Commit to tag; defaults to HEAD", false),
];
const PARAM_TAG_NAME: &[ActionParamSpec] = &[param("name", "Existing tag name", true)];
const PARAM_RESET: &[ActionParamSpec] = &[
    param("sha", "Commit to reset the current branch to", true),
    param("mode", "soft, mixed (default) or hard", false),
];
const PARAM_MERGE: &[ActionParamSpec] = &[param(
    "branch",
    "Branch to merge into the current one",
    true,
)];
const PARAM_REBASE: &[ActionParamSpec] =
    &[param("onto", "Branch to rebase the current one onto", true)];
const PARAM_RENAME: &[ActionParamSpec] = &[
    param("name", "Local branch to rename", true),
    param("new_name", "New branch name", true),
];
const PARAM_REMOTE_BRANCH: &[ActionParamSpec] = &[param(
    "branch",
    "Remote branch such as origin/feat (asks for confirmation in the app)",
    true,
)];
const PARAM_RESOLVE: &[ActionParamSpec] = &[
    param(
        "file",
        "Conflicted file relative to the repository root",
        true,
    ),
    param(
        "side",
        "resolved (git add), ours or theirs (ours/theirs ask in the app)",
        false,
    ),
];
const PARAM_SCOPE: &[ActionParamSpec] = &[param("scope", "all (every branch) or current", true)];
const PARAM_QUERY: &[ActionParamSpec] = &[param(
    "query",
    "Text to find in commit messages, authors or sha prefixes; empty closes the search",
    false,
)];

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
    spec(
        "git.select_commit",
        ShortcutAction::GitSelectCommit,
        "Select Commit",
        "Select a commit in the graph, scroll to it and show its details",
        PARAM_SHA,
    ),
    spec(
        "git.checkout_commit",
        ShortcutAction::GitCheckoutCommit,
        "Checkout Commit",
        "Ask in the app to check out a commit as a detached HEAD",
        PARAM_SHA,
    ),
    spec(
        "git.create_tag",
        ShortcutAction::GitCreateTag,
        "Create Tag",
        "Create a lightweight tag at a commit (local only)",
        PARAM_TAG,
    ),
    spec(
        "git.delete_tag",
        ShortcutAction::GitDeleteTag,
        "Delete Tag",
        "Ask in the app to delete a local tag",
        PARAM_TAG_NAME,
    ),
    spec(
        "git.push_tag",
        ShortcutAction::GitPushTag,
        "Push Tag",
        "Ask in the app to push a tag; pushing needs a Confirm click",
        PARAM_TAG_NAME,
    ),
    spec(
        "git.cherry_pick",
        ShortcutAction::GitCherryPick,
        "Cherry-pick",
        "Apply a commit onto the current branch; conflicts show the banner",
        PARAM_SHA,
    ),
    spec(
        "git.revert",
        ShortcutAction::GitRevert,
        "Revert Commit",
        "Create a commit that undoes a commit",
        PARAM_SHA,
    ),
    spec(
        "git.reset",
        ShortcutAction::GitReset,
        "Reset Branch",
        "Ask in the app to reset the current branch (hard needs a second confirm)",
        PARAM_RESET,
    ),
    spec(
        "git.undo_commit",
        ShortcutAction::GitUndoCommit,
        "Undo Last Commit",
        "Ask in the app to soft-reset HEAD~1 when the commit is not pushed",
        NO_PARAMS,
    ),
    spec(
        "git.merge",
        ShortcutAction::GitMerge,
        "Merge Branch",
        "Merge a branch into the current one; conflicts show the banner",
        PARAM_MERGE,
    ),
    spec(
        "git.rebase",
        ShortcutAction::GitRebase,
        "Rebase Branch",
        "Ask in the app to rebase the current branch onto another",
        PARAM_REBASE,
    ),
    spec(
        "git.rename_branch",
        ShortcutAction::GitRenameBranch,
        "Rename Branch",
        "Rename a local branch",
        PARAM_RENAME,
    ),
    spec(
        "git.delete_remote_branch",
        ShortcutAction::GitDeleteRemoteBranch,
        "Delete Remote Branch",
        "Ask in the app to delete a branch on its remote",
        PARAM_REMOTE_BRANCH,
    ),
    spec(
        "git.pull_rebase",
        ShortcutAction::GitPullRebase,
        "Pull (Rebase)",
        "git pull --rebase with the user's credentials",
        NO_PARAMS,
    ),
    spec(
        "git.fetch_all",
        ShortcutAction::GitFetchAll,
        "Fetch All",
        "git fetch --all with the user's credentials",
        NO_PARAMS,
    ),
    spec(
        "git.continue",
        ShortcutAction::GitContinue,
        "Continue Merge/Rebase",
        "Continue the stopped merge, rebase, cherry-pick or revert",
        NO_PARAMS,
    ),
    spec(
        "git.abort",
        ShortcutAction::GitAbort,
        "Abort Merge/Rebase",
        "Ask in the app to abort the stopped merge, rebase, cherry-pick or revert",
        NO_PARAMS,
    ),
    spec(
        "git.skip",
        ShortcutAction::GitSkip,
        "Skip Commit",
        "Ask in the app to skip the stopped rebase, cherry-pick or revert step",
        NO_PARAMS,
    ),
    spec(
        "git.resolve",
        ShortcutAction::GitResolve,
        "Resolve Conflict",
        "Mark a conflicted file resolved, or ask in the app to take ours/theirs",
        PARAM_RESOLVE,
    ),
    spec(
        "git.log_scope",
        ShortcutAction::GitLogScope,
        "Graph Scope",
        "Show every branch or only the current branch in the graph",
        PARAM_SCOPE,
    ),
    spec(
        "git.search",
        ShortcutAction::GitSearch,
        "Search Commits",
        "Find commits by message, author or sha and select the first match",
        PARAM_QUERY,
    ),
    spec(
        "git.show_graph",
        ShortcutAction::GitShowGraph,
        "Git View: Graph",
        "Open the Git view in Graph mode (commit graph, refs and details)",
        NO_PARAMS,
    ),
    spec(
        "git.show_changes",
        ShortcutAction::GitShowChanges,
        "Git View: Changes",
        "Open the Git view in Changes mode (stage, unstage, discard, diff and commit)",
        NO_PARAMS,
    ),
];
