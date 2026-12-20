//! Kubernetes section of Dev Tools (F57): first-use card, contexts (current marked), namespaces,
//! pods, deployments, services, secret names and recent events. Read-only.

use gpui::{Context, Div, div, prelude::*, rgb};

use super::WellsAppView;
use super::devtools_ui::{Load, LogTarget};
use super::devtools_view::{cells, heading, stop, text_line};
use super::team_workspace::button;
use crate::devtools::kube_load::Section;
use crate::devtools::{DevSource, KubeSnapshot, Pod};

const MAX_NAMESPACE_CHIPS: usize = 40;

impl WellsAppView {
    pub(super) fn render_kube_section(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let col = div().flex().flex_col().gap_1();
        if !ui.config.kubernetes {
            return col.child(self.render_enable_card(
                DevSource::Kubernetes,
                "Wells would run only `kubectl get`, `describe`, `logs` and `config get-contexts`/`current-context` with your kubeconfig. It never applies, deletes, execs, port-forwards, scales or switches your current context, and never shows Secret values.",
                cx,
            ));
        }
        match &ui.contexts {
            Load::Failed(status) => {
                col.child(self.devtools_status_line("devtools-kube-status", status))
            }
            Load::Ready(_) => col
                .child(self.render_kube_contexts(cx))
                .child(self.render_kube_body(cx)),
            _ => col.child(text_line("Reading kubeconfig contexts…", chrome.text_muted)),
        }
    }

    fn render_kube_contexts(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let Some(contexts) = ui.contexts.ready() else {
            return div();
        };
        let selected = self.kube_target().context;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(text_line("Context", chrome.text_muted));
        for (index, name) in contexts.names.iter().enumerate() {
            let star = if contexts.current.as_ref() == Some(name) {
                " ★"
            } else {
                ""
            };
            let chosen = name.clone();
            row = row.child(
                stop(button(
                    chrome,
                    format!("devtools-context-{index}"),
                    format!("{name}{star}"),
                ))
                .when(selected.as_ref() == Some(name), |b| {
                    b.bg(rgb(chrome.bg_active))
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Err(err) = view.select_kube(Some(&chosen), None, cx) {
                        view.panels.devtools.notice = Some(err);
                    }
                    cx.notify();
                })),
            );
        }
        row
    }

    fn render_namespaces(&self, snapshot: &KubeSnapshot, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(text_line("Namespace", chrome.text_muted));
        let names: Vec<String> = match &snapshot.namespaces {
            Ok(names) => names.iter().take(MAX_NAMESPACE_CHIPS).cloned().collect(),
            Err(_) => vec![snapshot.target.namespace.clone()],
        };
        for name in names {
            let chosen = name.clone();
            row = row.child(
                stop(button(chrome, format!("devtools-ns-{name}"), name.clone()))
                    .when(snapshot.target.namespace == name, |b| {
                        b.bg(rgb(chrome.bg_active))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Err(err) = view.select_kube(None, Some(&chosen), cx) {
                            view.panels.devtools.notice = Some(err);
                        }
                        cx.notify();
                    })),
            );
        }
        if let Err(status) = &snapshot.namespaces {
            row = row.child(text_line(
                format!("(cannot list namespaces: {})", status.key()),
                chrome.text_muted,
            ));
        }
        row
    }

    fn render_kube_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let col = div().flex().flex_col().gap_1();
        let snapshot = match &self.panels.devtools.snapshot {
            Load::Ready(snapshot) => snapshot,
            Load::Failed(status) => {
                return col.child(self.devtools_status_line("devtools-kube-status", status));
            }
            _ => return col.child(text_line("Loading cluster…", chrome.text_muted)),
        };
        col.child(self.render_namespaces(snapshot, cx))
            .child(heading("Pods", &chrome))
            .child(self.render_pods(&snapshot.pods, cx))
            .child(heading("Deployments", &chrome))
            .child(self.kube_rows("deployments", &snapshot.deployments, |d| {
                vec![
                    (d.name.clone(), 220.0),
                    (d.ready.clone(), 60.0),
                    (d.up_to_date.to_string(), 60.0),
                    (d.available.to_string(), 60.0),
                    (d.age.clone(), 60.0),
                ]
            }))
            .child(heading("Services", &chrome))
            .child(self.kube_rows("services", &snapshot.services, |s| {
                vec![
                    (s.name.clone(), 220.0),
                    (s.kind.clone(), 90.0),
                    (s.cluster_ip.clone(), 110.0),
                    (s.ports.clone(), 200.0),
                    (s.age.clone(), 60.0),
                ]
            }))
            .child(heading("Secrets (names only)", &chrome))
            .child(self.kube_rows("secrets", &snapshot.secrets, |name| {
                vec![(name.clone(), 320.0)]
            }))
            .child(heading("Recent events", &chrome))
            .child(self.render_events(snapshot))
    }

    fn kube_rows<T>(
        &self,
        what: &str,
        section: &Section<T>,
        row: impl Fn(&T) -> Vec<(String, f32)>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        match section {
            Ok(items) if items.is_empty() => {
                div().child(text_line(format!("No {what}."), chrome.text_muted))
            }
            Ok(items) => div()
                .flex()
                .flex_col()
                .children(items.iter().map(|i| cells(&row(i), chrome.text_secondary))),
            Err(status) => {
                div().child(self.devtools_status_line(&format!("devtools-{what}-status"), status))
            }
        }
    }

    fn render_pods(&self, pods: &Section<Pod>, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let items = match pods {
            Ok(items) if items.is_empty() => {
                return div().child(text_line("No pods.", chrome.text_muted));
            }
            Ok(items) => items,
            Err(status) => {
                return div().child(self.devtools_status_line("devtools-pods-status", status));
            }
        };
        let header = cells(
            &[
                ("NAME".into(), 220.0),
                ("READY".into(), 50.0),
                ("STATUS".into(), 130.0),
                ("RESTARTS".into(), 70.0),
                ("AGE".into(), 50.0),
            ],
            chrome.text_muted,
        );
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(items.iter().map(|pod| self.render_pod_row(pod, cx)))
    }

    fn render_pod_row(&self, pod: &Pod, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let healthy = matches!(pod.status.as_str(), "Running" | "Succeeded" | "Completed");
        let color = if healthy {
            chrome.text_secondary
        } else {
            chrome.accent_amber
        };
        cells(
            &[
                (pod.name.clone(), 220.0),
                (pod.ready.clone(), 50.0),
                (pod.status.clone(), 130.0),
                (pod.restarts.to_string(), 70.0),
                (pod.age.clone(), 50.0),
            ],
            color,
        )
        .items_center()
        .child(self.pod_logs_button(pod, cx))
        .child(self.pod_describe_button(pod, cx))
    }

    fn pod_logs_button(&self, pod: &Pod, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let name = pod.name.clone();
        let container = (pod.containers.len() > 1).then(|| pod.containers[0].clone());
        stop(button(
            self.workspace_chrome(),
            format!("devtools-pod-logs-{}", pod.name),
            "Logs",
        ))
        .on_click(cx.listener(move |view, _, _, cx| {
            let target = LogTarget::Pod {
                name: name.clone(),
                container: container.clone(),
            };
            if let Err(err) = view.load_devtools_logs(target, false, cx) {
                view.panels.devtools.notice = Some(err);
            }
            cx.notify();
        }))
    }

    fn pod_describe_button(&self, pod: &Pod, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let name = pod.name.clone();
        stop(button(
            self.workspace_chrome(),
            format!("devtools-pod-describe-{}", pod.name),
            "Describe",
        ))
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Err(err) = view.load_devtools_detail("pod", &name, cx) {
                view.panels.devtools.notice = Some(err);
            }
            cx.notify();
        }))
    }

    fn render_events(&self, snapshot: &KubeSnapshot) -> Div {
        let chrome = self.workspace_chrome();
        let events = match &snapshot.events {
            Ok(events) if events.is_empty() => {
                return div().child(text_line("No recent events.", chrome.text_muted));
            }
            Ok(events) => events,
            Err(status) => {
                return div().child(self.devtools_status_line("devtools-events-status", status));
            }
        };
        div()
            .flex()
            .flex_col()
            .children(events.iter().take(20).map(|e| {
                let color = if e.kind == "Warning" {
                    chrome.accent_amber
                } else {
                    chrome.text_secondary
                };
                cells(
                    &[
                        (e.age.clone(), 50.0),
                        (e.kind.clone(), 70.0),
                        (e.reason.clone(), 120.0),
                        (e.object.clone(), 200.0),
                        (format!("{} ×{}", e.message, e.count), 420.0),
                    ],
                    color,
                )
            }))
    }
}
