//! Dev Tools loads (F57): each starts a background job and applies its result. Kubernetes and
//! Docker loads return early unless the user enabled that source.

use gpui::Context;
use wells_core::now_epoch_ms;
use wells_protocol::ProcessState;

use super::WellsAppView;
use super::devtools_ui::{DevSection, Job, Load, LogTarget, POD_LOG_TAIL};
use crate::devtools::{
    DEFAULT_NAMESPACE, DescribeKind, DevSource, KubeTarget, LOG_TAIL_LINES, SessionRoot,
    SourceStatus, list_log_files, load_container_inspect, load_container_logs, load_containers,
    load_contexts, load_describe, load_pod_logs, load_ports, load_resources, load_snapshot,
    tail_file,
};
use crate::layout_profiles::PANEL_DEVTOOLS;

type LogWork =
    Box<dyn FnOnce(&crate::review::CancelToken) -> Result<Vec<String>, SourceStatus> + Send>;

fn now_ms() -> i64 {
    i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX)
}

impl WellsAppView {
    pub(super) fn devtools_source_on(&self, source: DevSource) -> bool {
        self.panels.devtools.config.enabled(source)
    }

    pub(super) fn kube_target(&self) -> KubeTarget {
        let ui = &self.panels.devtools;
        let context = ui.context.clone().or_else(|| {
            ui.contexts
                .ready()
                .and_then(|c| c.current.clone().or_else(|| c.names.first().cloned()))
        });
        KubeTarget::new(context.as_deref(), &ui.namespace)
    }

    pub(super) fn load_kube_contexts(&mut self, cx: &mut Context<Self>) {
        if !self.devtools_source_on(DevSource::Kubernetes) {
            return;
        }
        let env = self.devtools_env();
        self.panels.devtools.contexts = Load::Loading;
        self.spawn_devtools_job(
            Job::Contexts,
            cx,
            move |cancel| load_contexts(&env, cancel),
            |view, result| {
                let ui = &mut view.panels.devtools;
                if let Ok(contexts) = &result
                    && ui
                        .context
                        .as_ref()
                        .is_none_or(|c| !contexts.names.contains(c))
                {
                    ui.context = contexts
                        .current
                        .clone()
                        .or_else(|| contexts.names.first().cloned());
                }
                ui.contexts = Load::from_result(result);
                ui.snapshot = Load::Idle;
            },
        );
    }

    pub(super) fn load_kube_snapshot(&mut self, cx: &mut Context<Self>) {
        if !self.devtools_source_on(DevSource::Kubernetes)
            || self.panels.devtools.contexts.ready().is_none()
        {
            return;
        }
        let env = self.devtools_env();
        let target = self.kube_target();
        self.panels.devtools.snapshot = Load::Loading;
        self.spawn_devtools_job(
            Job::Snapshot,
            cx,
            move |cancel| load_snapshot(&env, &target, now_ms(), cancel),
            |view, result| view.panels.devtools.snapshot = Load::from_result(result),
        );
    }

    pub(super) fn load_devtools_detail(
        &mut self,
        kind: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let env = self.devtools_env();
        let name = name.trim().to_owned();
        if kind.trim() == "container" {
            if !self.devtools_source_on(DevSource::Docker) {
                return Err("Docker is off; enable it first".to_owned());
            }
            self.panels.devtools.detail = Some((format!("docker inspect {name}"), Load::Loading));
            self.spawn_devtools_job(
                Job::Detail,
                cx,
                move |cancel| load_container_inspect(&env, &name, cancel),
                apply_detail,
            );
            return Ok(());
        }
        let kind = DescribeKind::parse(kind)?;
        if !self.devtools_source_on(DevSource::Kubernetes) {
            return Err("Kubernetes is off; enable it first".to_owned());
        }
        let target = self.kube_target();
        self.panels.devtools.detail = Some((
            format!("kubectl describe {} {name}", kind.word()),
            Load::Loading,
        ));
        self.spawn_devtools_job(
            Job::Detail,
            cx,
            move |cancel| load_describe(&env, &target, kind, &name, cancel),
            apply_detail,
        );
        Ok(())
    }

    pub(super) fn load_devtools_ports(&mut self, cx: &mut Context<Self>) {
        let env = self.devtools_env();
        if self.panels.devtools.ports.ready().is_none() {
            self.panels.devtools.ports = Load::Loading;
        }
        self.spawn_devtools_job(
            Job::Ports,
            cx,
            move |cancel| load_ports(&env, cancel),
            |view, result| view.panels.devtools.ports = Load::from_result(result),
        );
    }

    pub(super) fn load_devtools_containers(&mut self, cx: &mut Context<Self>) {
        if !self.devtools_source_on(DevSource::Docker) {
            return;
        }
        let env = self.devtools_env();
        self.panels.devtools.containers = Load::Loading;
        self.spawn_devtools_job(
            Job::Containers,
            cx,
            move |cancel| load_containers(&env, cancel),
            |view, result| view.panels.devtools.containers = Load::from_result(result),
        );
    }

    pub(super) fn devtools_session_roots(&self) -> Vec<SessionRoot> {
        self.state
            .sessions
            .iter()
            .filter_map(|s| match s.process {
                ProcessState::Running { pid } => Some(SessionRoot {
                    label: s.name.clone().unwrap_or_else(|| s.id.as_str().to_owned()),
                    session_id: s.id.as_str().to_owned(),
                    pid,
                }),
                _ => None,
            })
            .collect()
    }

    pub(super) fn load_devtools_resources(&mut self, cx: &mut Context<Self>) {
        let env = self.devtools_env();
        let roots = self.devtools_session_roots();
        let ui = &mut self.panels.devtools;
        ui.mark_resources();
        if ui.resources.ready().is_none() {
            ui.resources = Load::Loading;
        }
        self.spawn_devtools_job(
            Job::Resources,
            cx,
            move |cancel| Ok(load_resources(&env, &roots, cancel)),
            |view, result| view.panels.devtools.resources = Load::from_result(result),
        );
    }

    pub(super) fn refresh_wells_log_list(&mut self) {
        let ui = &mut self.panels.devtools;
        ui.wells_logs = ui
            .log_dir
            .as_deref()
            .and_then(|dir| list_log_files(dir).ok())
            .unwrap_or_default();
    }

    fn log_work(&self, target: &LogTarget) -> Result<LogWork, String> {
        let ui = &self.panels.devtools;
        let env = self.devtools_env();
        Ok(match target.clone() {
            LogTarget::Wells(name) => {
                let file = ui
                    .wells_logs
                    .iter()
                    .find(|f| f.name == name)
                    .ok_or_else(|| format!("no Wells log named `{name}`"))?;
                let path = file.path.clone();
                Box::new(move |_| tail_file(&path, LOG_TAIL_LINES).map_err(SourceStatus::Failed))
            }
            LogTarget::File(name) => {
                let entry = ui
                    .config
                    .log_file(&name)
                    .ok_or_else(|| format!("no log entry named `{name}`"))?;
                let path = entry.path.clone();
                Box::new(move |_| tail_file(&path, LOG_TAIL_LINES).map_err(SourceStatus::Failed))
            }
            LogTarget::Pod { name, container } => {
                if !ui.config.kubernetes {
                    return Err("Kubernetes is off; enable it first".to_owned());
                }
                let target = self.kube_target();
                Box::new(move |cancel| {
                    load_pod_logs(
                        &env,
                        &target,
                        &name,
                        container.as_deref(),
                        POD_LOG_TAIL,
                        cancel,
                    )
                })
            }
            LogTarget::Container(id) => {
                if !ui.config.docker {
                    return Err("Docker is off; enable it first".to_owned());
                }
                Box::new(move |cancel| load_container_logs(&env, &id, POD_LOG_TAIL, cancel))
            }
        })
    }

    /// Shows `target` in the log viewer; `keep` leaves the old lines visible while re-reading.
    pub(super) fn load_devtools_logs(
        &mut self,
        target: LogTarget,
        keep: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if matches!(target, LogTarget::Wells(_)) {
            self.refresh_wells_log_list();
        }
        let work = self.log_work(&target)?;
        let ui = &mut self.panels.devtools;
        if ui.log_target.as_ref() != Some(&target) || !keep {
            ui.log_lines = Load::Loading;
        }
        ui.log_target = Some(target);
        ui.mark_follow();
        self.spawn_devtools_job(Job::LogTail, cx, work, |view, result| {
            view.panels.devtools.log_lines = Load::from_result(result);
        });
        Ok(())
    }

    pub(super) fn select_kube(
        &mut self,
        context: Option<&str>,
        namespace: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let ui = &mut self.panels.devtools;
        if let Some(context) = context.map(str::trim) {
            let known = ui
                .contexts
                .ready()
                .is_some_and(|c| c.names.iter().any(|n| n == context));
            if !known {
                return Err(format!("unknown context `{context}`"));
            }
            ui.context = Some(context.to_owned());
        }
        if let Some(namespace) = namespace.map(str::trim) {
            if !crate::devtools::policy::is_kube_name(namespace) {
                return Err(format!("`{namespace}` is not a valid namespace"));
            }
            namespace.clone_into(&mut ui.namespace);
        }
        ui.detail = None;
        if matches!(ui.log_target, Some(LogTarget::Pod { .. })) {
            ui.log_target = None;
            ui.log_lines = Load::Idle;
        }
        self.load_kube_snapshot(cx);
        Ok(())
    }

    pub(super) fn refresh_devtools_section(&mut self, cx: &mut Context<Self>) {
        match self.panels.devtools.section {
            DevSection::Kubernetes => {
                if self.panels.devtools.contexts.ready().is_some() {
                    self.load_kube_snapshot(cx);
                } else {
                    self.load_kube_contexts(cx);
                }
            }
            DevSection::Local => {
                self.load_devtools_ports(cx);
                self.load_devtools_containers(cx);
            }
            DevSection::Resources => self.load_devtools_resources(cx),
            DevSection::Logs => self.refresh_wells_log_list(),
        }
        if let Some(target) = self.panels.devtools.log_target.clone()
            && target.section() == self.panels.devtools.section
        {
            let _ = self.load_devtools_logs(target, true, cx);
        }
    }

    fn devtools_visible(&self) -> (bool, bool) {
        (
            self.panels.devtools.open,
            self.panel_visible(PANEL_DEVTOOLS),
        )
    }

    /// Per-frame: starts first loads for what is on screen, resources and followed logs on a
    /// timer. Kubernetes and Docker only after the user enabled them.
    pub(super) fn tick_devtools(&mut self, cx: &mut Context<Self>) {
        let (page, panel) = self.devtools_visible();
        if !page && !panel {
            return;
        }
        let section = self.panels.devtools.section;
        let kube_shown = panel || section == DevSection::Kubernetes;
        if kube_shown && self.devtools_source_on(DevSource::Kubernetes) {
            let ui = &self.panels.devtools;
            if matches!(ui.contexts, Load::Idle) && !ui.running(Job::Contexts) {
                self.load_kube_contexts(cx);
            } else if ui.contexts.ready().is_some()
                && matches!(ui.snapshot, Load::Idle)
                && !ui.running(Job::Snapshot)
            {
                self.load_kube_snapshot(cx);
            }
        }
        let local_shown = panel || section == DevSection::Local;
        if local_shown && matches!(self.panels.devtools.ports, Load::Idle) {
            self.load_devtools_ports(cx);
        }
        if local_shown
            && self.devtools_source_on(DevSource::Docker)
            && matches!(self.panels.devtools.containers, Load::Idle)
        {
            self.load_devtools_containers(cx);
        }
        self.tick_devtools_timers(page, panel, cx);
    }

    fn tick_devtools_timers(&mut self, page: bool, panel: bool, cx: &mut Context<Self>) {
        let ui = &self.panels.devtools;
        let resources_shown = panel || (page && ui.section == DevSection::Resources);
        if resources_shown && ui.resources_due() && !ui.running(Job::Resources) {
            self.load_devtools_resources(cx);
        }
        let ui = &self.panels.devtools;
        if page && ui.section == DevSection::Logs && ui.wells_logs.is_empty() {
            self.refresh_wells_log_list();
        }
        let ui = &self.panels.devtools;
        if page
            && ui.follow_due()
            && !ui.running(Job::LogTail)
            && let Some(target) = ui.log_target.clone()
            && target.section() == ui.section
            && self.load_devtools_logs(target, true, cx).is_err()
        {
            self.panels.devtools.follow = false;
        }
    }

    pub(super) fn devtools_default_namespace(&mut self) {
        if self.panels.devtools.namespace.is_empty() {
            DEFAULT_NAMESPACE.clone_into(&mut self.panels.devtools.namespace);
        }
    }
}

fn apply_detail(view: &mut WellsAppView, result: Result<String, SourceStatus>) {
    if let Some((title, _)) = view.panels.devtools.detail.take() {
        view.panels.devtools.detail = Some((title, Load::from_result(result)));
    }
}
