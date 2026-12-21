//! Dev Tools state (F57, ADR-0044): which section is shown, what each source loaded, and the
//! background jobs. Every job runs off the UI thread with its own cancel token; a newer job of
//! the same kind cancels the older one and stale results are dropped by generation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{Context, Task};

use super::WellsAppView;
use crate::devtools::{
    Container, DevToolsConfig, DevToolsEnv, KubeContexts, KubeSnapshot, ListeningPort, LogFile,
    ResourceSnapshot, SourceStatus, load_config,
};
use crate::keymap::ShortcutAction;
use crate::review::CancelToken;

pub(super) const FOLLOW_EVERY: Duration = Duration::from_secs(3);
pub(super) const RESOURCES_EVERY: Duration = Duration::from_secs(5);
pub(super) const POD_LOG_TAIL: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DevSection {
    #[default]
    Kubernetes,
    Local,
    Resources,
    Logs,
}

impl DevSection {
    pub(super) const ALL: [Self; 4] = [Self::Kubernetes, Self::Local, Self::Resources, Self::Logs];

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::Kubernetes => "kubernetes",
            Self::Local => "local",
            Self::Resources => "resources",
            Self::Logs => "logs",
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Kubernetes => "Kubernetes",
            Self::Local => "Local services",
            Self::Resources => "Resources",
            Self::Logs => "Logs & traces",
        }
    }

    pub(super) fn parse(raw: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|s| s.id() == raw.trim())
            .ok_or_else(|| format!("unknown section `{raw}` (kubernetes, local, resources, logs)"))
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(SourceStatus),
}

impl<T> Load<T> {
    pub(super) const fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn from_result(result: Result<T, SourceStatus>) -> Self {
        result.map_or_else(Self::Failed, Self::Ready)
    }

    pub(super) fn state_key(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Loading => "loading",
            Self::Ready(_) => "ready",
            Self::Failed(status) => status.key(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Job {
    Contexts,
    Snapshot,
    Detail,
    Ports,
    Containers,
    Resources,
    LogTail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LogTarget {
    Wells(String),
    File(String),
    Pod {
        name: String,
        container: Option<String>,
    },
    Container(String),
}

impl LogTarget {
    pub(super) const fn section(&self) -> DevSection {
        match self {
            Self::Wells(_) | Self::File(_) => DevSection::Logs,
            Self::Pod { .. } => DevSection::Kubernetes,
            Self::Container(_) => DevSection::Local,
        }
    }

    pub(super) fn title(&self) -> String {
        match self {
            Self::Wells(name) => format!("Wells log · {name}"),
            Self::File(name) => format!("Log entry · {name}"),
            Self::Pod {
                name,
                container: Some(c),
            } => format!("Pod logs · {name} · {c}"),
            Self::Pod { name, .. } => format!("Pod logs · {name}"),
            Self::Container(id) => format!("Container logs · {id}"),
        }
    }
}

pub(super) struct Running {
    generation: u64,
    cancel: CancelToken,
    _task: Task<()>,
}

#[derive(Default)]
pub(super) struct DevToolsUi {
    pub(super) open: bool,
    pub(super) section: DevSection,
    pub(super) config_dir: Option<PathBuf>,
    pub(super) config: DevToolsConfig,
    pub(super) log_dir: Option<PathBuf>,
    pub(super) env_override: Option<DevToolsEnv>,
    pub(super) notice: Option<String>,
    pub(super) settings_error: Option<String>,
    pub(super) contexts: Load<KubeContexts>,
    pub(super) context: Option<String>,
    pub(super) namespace: String,
    pub(super) snapshot: Load<KubeSnapshot>,
    pub(super) ports: Load<Vec<ListeningPort>>,
    pub(super) containers: Load<Vec<Container>>,
    pub(super) resources: Load<ResourceSnapshot>,
    pub(super) detail: Option<(String, Load<String>)>,
    pub(super) log_target: Option<LogTarget>,
    pub(super) log_lines: Load<Vec<String>>,
    pub(super) follow: bool,
    pub(super) filter: String,
    pub(super) filter_focused: bool,
    pub(super) wells_logs: Vec<LogFile>,
    pub(super) jobs: BTreeMap<Job, Running>,
    generation: u64,
    resources_at: Option<Instant>,
    follow_at: Option<Instant>,
}

impl DevToolsUi {
    pub(super) fn new(config_dir: Option<PathBuf>, log_dir: &Path) -> Self {
        let loaded = config_dir.as_deref().map(load_config).unwrap_or_default();
        Self {
            config_dir,
            config: loaded.config,
            settings_error: loaded.warning.clone(),
            notice: loaded.warning,
            log_dir: Some(log_dir.to_path_buf()),
            ..Self::default()
        }
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.filter_focused = false;
    }

    pub(super) fn running(&self, job: Job) -> bool {
        self.jobs.contains_key(&job)
    }

    pub(super) fn any_running(&self) -> bool {
        !self.jobs.is_empty()
    }

    fn begin(&mut self, job: Job) -> (u64, CancelToken) {
        if let Some(old) = self.jobs.remove(&job) {
            old.cancel.cancel();
        }
        self.generation += 1;
        (self.generation, CancelToken::default())
    }

    fn is_current(&self, job: Job, generation: u64) -> bool {
        self.jobs
            .get(&job)
            .is_some_and(|r| r.generation == generation)
    }

    /// Cancels every running job; each reports `Cancelled` when its process group is gone.
    pub(super) fn cancel_all(&mut self) -> usize {
        for running in self.jobs.values() {
            running.cancel.cancel();
        }
        self.follow = false;
        self.jobs.len()
    }

    pub(super) fn resources_due(&self) -> bool {
        self.resources_at
            .is_none_or(|at| at.elapsed() >= RESOURCES_EVERY)
    }

    pub(super) fn follow_due(&self) -> bool {
        self.follow && self.follow_at.is_none_or(|at| at.elapsed() >= FOLLOW_EVERY)
    }

    pub(super) fn mark_resources(&mut self) {
        self.resources_at = Some(Instant::now());
    }

    pub(super) fn mark_follow(&mut self) {
        self.follow_at = Some(Instant::now());
    }

    pub(super) fn reset_kube(&mut self) {
        self.contexts = Load::Idle;
        self.snapshot = Load::Idle;
        self.context = None;
        if matches!(self.log_target, Some(LogTarget::Pod { .. })) {
            self.log_target = None;
            self.log_lines = Load::Idle;
        }
        self.detail = None;
    }
}

#[must_use]
pub(super) const fn is_devtools_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::DevToolsOpen
            | ShortcutAction::DevToolsRefresh
            | ShortcutAction::DevToolsEnableSource
            | ShortcutAction::DevToolsSelect
            | ShortcutAction::DevToolsLogs
            | ShortcutAction::DevToolsDescribe
            | ShortcutAction::DevToolsCancel
            | ShortcutAction::DevToolsOpenLink
            | ShortcutAction::DevToolsAddEntry
            | ShortcutAction::DevToolsRemoveEntry
    )
}

impl WellsAppView {
    pub(super) fn devtools_env(&self) -> DevToolsEnv {
        self.panels
            .devtools
            .env_override
            .clone()
            .unwrap_or_else(|| DevToolsEnv::from_process(&self.restore_search_path()))
    }

    /// Runs `work` on the background executor; `apply` sees the result only if no newer job of
    /// the same kind started meanwhile.
    pub(super) fn spawn_devtools_job<T: Send + 'static>(
        &mut self,
        job: Job,
        cx: &mut Context<Self>,
        work: impl FnOnce(&CancelToken) -> T + Send + 'static,
        apply: fn(&mut Self, T),
    ) {
        let (generation, cancel) = self.panels.devtools.begin(job);
        let token = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { work(&token) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if !view.panels.devtools.is_current(job, generation) {
                    return;
                }
                view.panels.devtools.jobs.remove(&job);
                apply(view, result);
                cx.notify();
            });
        });
        self.panels.devtools.jobs.insert(
            job,
            Running {
                generation,
                cancel,
                _task: task,
            },
        );
    }
}
