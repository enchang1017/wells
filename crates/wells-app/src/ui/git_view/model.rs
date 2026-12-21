use std::sync::Arc;
use std::time::Instant;

use gpui::{Pixels, Point};

use crate::review::{
    BranchRef, CancelToken, Change, CommitDetail, FileStat, GitOp, Graph, InProgress, LogCommit,
    LogScope, MenuTarget, PatchFile, PatchSource, PrDraft, PushPreview, RefPill, StashEntry,
    TagRef, WorkingStatus, Worktree,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum GitField {
    Summary,
    Description,
    Prompt,
    Search,
    Filter,
    PrTitle,
    PrBody,
}

impl GitField {
    pub(super) const fn multiline(self) -> bool {
        matches!(self, Self::Description | Self::PrBody)
    }
}

pub(in crate::ui) struct LogData {
    pub(in crate::ui) commits: Vec<LogCommit>,
    pub(in crate::ui) more: bool,
    pub(in crate::ui) graph: Graph,
    pub(in crate::ui) pills: Vec<Vec<RefPill>>,
    pub(in crate::ui) wip: bool,
    pub(in crate::ui) fingerprint: String,
}

impl LogData {
    pub(in crate::ui) fn row_count(&self) -> usize {
        self.commits.len() + usize::from(self.wip)
    }

    pub(in crate::ui) fn commit_at(&self, row: usize) -> Option<&LogCommit> {
        let index = row.checked_sub(usize::from(self.wip))?;
        self.commits.get(index)
    }

    pub(in crate::ui) fn row_of(&self, sha: &str) -> Option<usize> {
        let index = self
            .commits
            .iter()
            .position(|c| c.sha == sha || (sha.len() >= 7 && c.sha.starts_with(sha)))?;
        Some(index + usize::from(self.wip))
    }
}

pub(in crate::ui) struct Snapshot {
    pub(in crate::ui) root: String,
    pub(in crate::ui) status: WorkingStatus,
    pub(in crate::ui) branches: Vec<BranchRef>,
    pub(in crate::ui) tags: Vec<TagRef>,
    pub(in crate::ui) stashes: Vec<StashEntry>,
    pub(in crate::ui) worktrees: Vec<Worktree>,
    pub(in crate::ui) remotes: Vec<String>,
    pub(in crate::ui) log: Arc<LogData>,
    pub(in crate::ui) in_progress: Option<InProgress>,
    pub(in crate::ui) head: Option<String>,
    pub(in crate::ui) head_pushed: bool,
    pub(in crate::ui) head_has_parent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum Pending {
    Discard(Vec<Change>),
    DeleteBranch { name: String, force: bool },
    DropStash(StashEntry),
    Push(PushPreview),
    CreatePr(PrDraft),
    Op { op: GitOp, armed: bool },
}

pub(in crate::ui) struct Running {
    pub(in crate::ui) label: String,
    pub(in crate::ui) cancel: CancelToken,
    pub(in crate::ui) started: Instant,
}

pub(in crate::ui) struct DiffSelection {
    pub(in crate::ui) source: PatchSource,
    pub(in crate::ui) path: String,
    pub(in crate::ui) patch: Option<Result<PatchFile, String>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::ui) enum DiffMode {
    #[default]
    Unified,
    Split,
}

pub(in crate::ui) type Loaded<T> = Option<Result<T, String>>;

pub(in crate::ui) enum Detail {
    Wip,
    Commit {
        sha: String,
        detail: Loaded<CommitDetail>,
    },
    Compare {
        range: String,
        label: String,
        files: Loaded<Vec<FileStat>>,
    },
    Stash {
        entry: StashEntry,
        files: Loaded<Vec<FileStat>>,
    },
}

impl Detail {
    pub(in crate::ui) fn commit_sha(&self) -> Option<&str> {
        match self {
            Self::Commit { sha, .. } => Some(sha),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(in crate::ui) struct SearchState {
    pub(in crate::ui) query: String,
    pub(in crate::ui) matches: Vec<usize>,
    pub(in crate::ui) current: Option<usize>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::ui) enum GitMode {
    #[default]
    Graph,
    Changes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct SpaceRepo {
    pub(in crate::ui) space: String,
    pub(in crate::ui) root: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct NotRepo {
    pub(in crate::ui) target: super::GitTarget,
    pub(in crate::ui) repos: Vec<SpaceRepo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct FolderPick {
    pub(in crate::ui) base: String,
    pub(in crate::ui) dir: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum Handle {
    Sidebar,
    Detail,
    Changes,
    Graph,
    Author,
    Date,
    Sha,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::ui) struct Widths {
    pub(in crate::ui) sidebar: f32,
    pub(in crate::ui) detail: f32,
    pub(in crate::ui) changes: f32,
    pub(in crate::ui) graph: f32,
    pub(in crate::ui) author: f32,
    pub(in crate::ui) date: f32,
    pub(in crate::ui) sha: f32,
}

impl Default for Widths {
    fn default() -> Self {
        Self {
            sidebar: 220.0,
            detail: 360.0,
            changes: 400.0,
            graph: 0.0,
            author: 116.0,
            date: 100.0,
            sha: 72.0,
        }
    }
}

impl Widths {
    pub(in crate::ui) const fn get(&self, handle: Handle) -> f32 {
        match handle {
            Handle::Sidebar => self.sidebar,
            Handle::Detail => self.detail,
            Handle::Changes => self.changes,
            Handle::Graph => self.graph,
            Handle::Author => self.author,
            Handle::Date => self.date,
            Handle::Sha => self.sha,
        }
    }

    pub(in crate::ui) fn with(self, handle: Handle, value: f32) -> Self {
        let (min, max) = match handle {
            Handle::Sidebar => (150.0, 480.0),
            Handle::Detail | Handle::Changes => (260.0, 720.0),
            Handle::Graph => (36.0, 600.0),
            Handle::Author | Handle::Date => (48.0, 320.0),
            Handle::Sha => (48.0, 160.0),
        };
        let value = value.clamp(min, max);
        match handle {
            Handle::Sidebar => Self {
                sidebar: value,
                ..self
            },
            Handle::Detail => Self {
                detail: value,
                ..self
            },
            Handle::Changes => Self {
                changes: value,
                ..self
            },
            Handle::Graph => Self {
                graph: value,
                ..self
            },
            Handle::Author => Self {
                author: value,
                ..self
            },
            Handle::Date => Self {
                date: value,
                ..self
            },
            Handle::Sha => Self { sha: value, ..self },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::ui) struct Drag {
    pub(in crate::ui) handle: Handle,
    pub(in crate::ui) start_x: f32,
    pub(in crate::ui) start: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum PromptKind {
    Branch { start: Option<String> },
    Tag { sha: String },
    Rename { old: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct Prompt {
    pub(in crate::ui) kind: PromptKind,
    pub(in crate::ui) value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::ui) struct OpenMenu {
    pub(in crate::ui) target: MenuTarget,
    pub(in crate::ui) at: Point<Pixels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::ui) enum Section {
    Local,
    Remote,
    Tags,
    Stashes,
    Worktrees,
}

pub(in crate::ui) const fn scope_label(scope: LogScope) -> &'static str {
    match scope {
        LogScope::All => "All branches",
        LogScope::Current => "Current branch",
    }
}
