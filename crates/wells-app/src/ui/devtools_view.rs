//! Dev Tools rendering (F57): the ⌘⇧K page frame, the Local services, Resources and Logs &
//! traces sections, the shared log viewer and detail pane, and the dock panel summary.

use gpui::{Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::devtools_ui::{DevSection, Load, LogTarget};
use super::team_workspace::{button, status_dot};
use super::{ThemePalette, WellsAppView, with_hit_target};
use crate::devtools::{DevSource, SourceStatus, filter_lines, format_bytes};

pub(super) const MAX_SHOWN_LINES: usize = 400;

pub(super) fn stop<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(super) fn text_line(text: impl Into<String>, color: u32) -> Div {
    div().text_xs().text_color(rgb(color)).child(text.into())
}

pub(super) fn heading(text: impl Into<String>, chrome: &ThemePalette) -> Div {
    div()
        .pt_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(chrome.text_primary))
        .child(text.into())
}

pub(super) fn cells(values: &[(String, f32)], color: u32) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .gap_2()
        .text_xs()
        .text_color(rgb(color));
    for (value, width) in values {
        row = row.child(
            div()
                .w(px(*width))
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(value.clone()),
        );
    }
    row
}

fn mono_lines(id: &str, lines: &[String], chrome: &ThemePalette) -> Stateful<Div> {
    let start = lines.len().saturating_sub(MAX_SHOWN_LINES);
    let el = div()
        .id(id.to_owned())
        .debug_selector({
            let id = id.to_owned();
            move || id.clone()
        })
        .flex()
        .flex_col()
        .p_2()
        .rounded_md()
        .bg(rgb(chrome.bg_input))
        .font_family("Menlo")
        .text_xs()
        .text_color(rgb(chrome.text_secondary))
        .children(
            lines[start..]
                .iter()
                .map(|l| div().whitespace_nowrap().child(l.clone())),
        );
    with_hit_target(el, id)
}

impl WellsAppView {
    pub(super) fn devtools_status_line(&self, id: &str, status: &SourceStatus) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let color = match status {
            SourceStatus::Denied(_) | SourceStatus::Failed(_) => chrome.accent_red,
            SourceStatus::Unreachable(_) => chrome.accent_amber,
            _ => chrome.text_muted,
        };
        let selector = id.to_owned();
        let el = div()
            .id(id.to_owned())
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .child(status_dot(color))
            .child(text_line(status.message(), chrome.text_muted));
        with_hit_target(el, id)
    }

    pub(super) fn render_devtools_page(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let content = div()
            .id("devtools-content")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.render_devtools_section(cx));
        div()
            .id("devtools-page")
            .debug_selector(|| "devtools-page".to_owned())
            .w_full()
            .h_full()
            .m_6()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_lg()
            .bg(rgb(chrome.bg_elevated))
            .border_1()
            .border_color(rgb(chrome.border))
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(self.render_devtools_header(cx))
            .when_some(ui.notice.clone(), |page, notice| {
                page.child(text_line(notice, chrome.accent_amber))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(self.render_devtools_nav(cx))
                    .child(content),
            )
    }

    fn render_devtools_header(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let running = self.panels.devtools.any_running();
        let actions =
            div()
                .flex()
                .gap_1()
                .child(
                    stop(button(chrome, "devtools-refresh", "Refresh")).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.refresh_devtools_section(cx);
                            cx.notify();
                        },
                    )),
                )
                .when(running, |row| {
                    row.child(stop(button(chrome, "devtools-cancel", "Cancel")).on_click(
                        cx.listener(|view, _, _, cx| {
                            let n = view.panels.devtools.cancel_all();
                            view.panels.devtools.notice =
                                Some(format!("Cancelled {n} running load(s)."));
                            cx.notify();
                        }),
                    ))
                })
                .child(
                    stop(button(chrome, "devtools-close", "Close · Esc")).on_click(cx.listener(
                        |view, _, window, cx| {
                            view.panels.devtools.close();
                            view.focus_handle.focus(window, cx);
                            cx.notify();
                        },
                    )),
                );
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Dev Tools · read-only"),
            )
            .child(actions)
    }

    fn section_dot(&self, section: DevSection) -> u32 {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let state = match section {
            DevSection::Kubernetes if !ui.config.kubernetes => "off",
            DevSection::Kubernetes => self.kube_state_key(),
            DevSection::Local => ui.ports.state_key(),
            DevSection::Resources => ui.resources.state_key(),
            DevSection::Logs => "ready",
        };
        match state {
            "ready" | "contexts" => chrome.accent_emerald,
            "loading" => chrome.accent,
            "forbidden" | "failed" => chrome.accent_red,
            "unreachable" => chrome.accent_amber,
            _ => chrome.text_muted,
        }
    }

    fn render_devtools_nav(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let current = self.panels.devtools.section;
        let mut nav = div().w(px(170.0)).flex_none().flex().flex_col().gap_1();
        for section in DevSection::ALL {
            let label = div()
                .flex()
                .items_center()
                .gap_2()
                .child(status_dot(self.section_dot(section)))
                .child(section.label());
            let item = stop(button(
                chrome,
                format!("devtools-nav-{}", section.id()),
                label,
            ))
            .when(section == current, |b| b.bg(rgb(chrome.bg_active)))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.show_devtools_section(section, cx);
                cx.notify();
            }));
            nav = nav.child(item);
        }
        nav
    }

    fn render_devtools_section(&self, cx: &mut Context<Self>) -> Div {
        let section = self.panels.devtools.section;
        let body = match section {
            DevSection::Kubernetes => self.render_kube_section(cx),
            DevSection::Local => self.render_local_section(cx),
            DevSection::Resources => self.render_resources_section(),
            DevSection::Logs => self.render_logs_section(cx),
        };
        let ui = &self.panels.devtools;
        let detail_here = matches!(section, DevSection::Kubernetes | DevSection::Local);
        body.when(detail_here && ui.detail.is_some(), |col| {
            col.child(self.render_devtools_detail(cx))
        })
        .when(
            ui.log_target
                .as_ref()
                .is_some_and(|t| t.section() == section),
            |col| col.child(self.render_log_viewer(cx)),
        )
    }

    pub(super) fn render_enable_card(
        &self,
        source: DevSource,
        what: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let enable = stop(button(
            chrome,
            format!("devtools-enable-{}", source.id()),
            format!("Enable read-only {}", source.label()),
        ))
        .border_1()
        .border_color(rgb(chrome.accent))
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Err(err) = view.set_devtools_source(source, true, cx) {
                view.panels.devtools.notice = Some(err);
            }
            cx.notify();
        }));
        let card = div()
            .id(format!("devtools-first-use-{}", source.id()))
            .debug_selector(move || format!("devtools-first-use-{}", source.id()))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(chrome.border))
            .bg(rgb(chrome.bg_input))
            .child(heading(format!("{} is off", source.label()), &chrome))
            .child(text_line(what.to_owned(), chrome.text_muted))
            .child(div().flex().child(enable));
        with_hit_target(card, format!("devtools-first-use-{}", source.id()))
    }

    fn render_local_section(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(heading("Listening TCP ports", &chrome));
        col = match &ui.ports {
            Load::Ready(ports) if ports.is_empty() => {
                col.child(text_line("Nothing is listening.", chrome.text_muted))
            }
            Load::Ready(ports) => col
                .child(cells(
                    &[
                        ("PORT".into(), 60.0),
                        ("PROCESS".into(), 160.0),
                        ("PID".into(), 70.0),
                        ("ADDRESS".into(), 220.0),
                    ],
                    chrome.text_muted,
                ))
                .children(ports.iter().map(|p| self.render_port_row(p, cx))),
            Load::Failed(status) => {
                col.child(self.devtools_status_line("devtools-ports-status", status))
            }
            _ => col.child(text_line("Reading ports…", chrome.text_muted)),
        };
        col = col.child(heading("Docker containers", &chrome));
        if !ui.config.docker {
            return col.child(self.render_enable_card(
                DevSource::Docker,
                "Wells would run only `docker ps`, `docker logs` and `docker inspect` (environment values masked). It never starts, stops or removes containers.",
                cx,
            ));
        }
        col.child(self.render_containers(cx))
    }

    fn render_port_row(
        &self,
        port: &crate::devtools::ListeningPort,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let number = port.port;
        let row = cells(
            &[
                (number.to_string(), 60.0),
                (port.command.clone(), 160.0),
                (port.pid.to_string(), 70.0),
                (port.addresses.join(" "), 220.0),
            ],
            chrome.text_secondary,
        )
        .items_center();
        if !port.local_http() {
            return row;
        }
        row.child(
            stop(button(
                chrome,
                format!("devtools-port-open-{number}"),
                "Open",
            ))
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Err(err) = view.open_devtools_port(number) {
                    view.panels.devtools.notice = Some(err);
                }
                cx.notify();
            })),
        )
    }

    fn render_containers(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let col = div().flex().flex_col().gap_1();
        match &self.panels.devtools.containers {
            Load::Ready(list) if list.is_empty() => {
                col.child(text_line("No running containers.", chrome.text_muted))
            }
            Load::Ready(list) => {
                col.children(list.iter().map(|c| self.render_container_row(c, cx)))
            }
            Load::Failed(status) => {
                col.child(self.devtools_status_line("devtools-docker-status", status))
            }
            _ => col.child(text_line("Reading containers…", chrome.text_muted)),
        }
    }

    fn render_container_row(&self, c: &crate::devtools::Container, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let (logs_id, inspect_id) = (c.id.clone(), c.id.clone());
        let logs = stop(button(
            chrome,
            format!("devtools-container-logs-{}", c.id),
            "Logs",
        ))
        .on_click(cx.listener(move |view, _, _, cx| {
            let _ = view.load_devtools_logs(LogTarget::Container(logs_id.clone()), false, cx);
            cx.notify();
        }));
        let inspect = stop(button(
            chrome,
            format!("devtools-container-inspect-{}", c.id),
            "Inspect",
        ))
        .on_click(cx.listener(move |view, _, _, cx| {
            let _ = view.load_devtools_detail("container", &inspect_id, cx);
            cx.notify();
        }));
        cells(
            &[
                (c.name.clone(), 160.0),
                (c.image.clone(), 180.0),
                (c.status.clone(), 140.0),
                (c.ports.clone(), 220.0),
            ],
            chrome.text_secondary,
        )
        .items_center()
        .child(logs)
        .child(inspect)
    }

    fn render_resources_section(&self) -> Div {
        let chrome = self.workspace_chrome();
        let col = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(heading("This Mac", &chrome));
        let Some(snapshot) = self.panels.devtools.resources.ready() else {
            return col.child(text_line("Reading resources…", chrome.text_muted));
        };
        let machine = &snapshot.machine;
        let pair = |used: Option<u64>, total: Option<u64>| match (used, total) {
            (Some(u), Some(t)) => format!("{} / {}", format_bytes(u), format_bytes(t)),
            (_, Some(t)) => format!("? / {}", format_bytes(t)),
            _ => "unknown".to_owned(),
        };
        let cpu = machine.cpu_percent.map_or_else(
            || "unknown".to_owned(),
            |c| format!("{c:.0}% of {} cores", machine.cpus.unwrap_or(0)),
        );
        let col = col
            .child(text_line(format!("CPU     {cpu}"), chrome.text_secondary))
            .child(text_line(
                format!("Memory  {}", pair(machine.mem_used, machine.mem_total)),
                chrome.text_secondary,
            ))
            .child(text_line(
                format!("Disk /  {}", pair(machine.disk_used, machine.disk_total)),
                chrome.text_secondary,
            ))
            .when_some(snapshot.ps_error.as_ref(), |col, status| {
                col.child(self.devtools_status_line("devtools-ps-status", status))
            })
            .child(heading("Wells sessions", &chrome));
        if snapshot.sessions.is_empty() {
            return col.child(text_line("No running Wells sessions.", chrome.text_muted));
        }
        col.children(
            snapshot
                .sessions
                .iter()
                .map(|tree| self.render_session_tree(tree)),
        )
    }

    fn render_session_tree(&self, tree: &crate::devtools::SessionTree) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let id = format!("devtools-session-{}", tree.session_id);
        let selector = id.clone();
        let header = format!(
            "{} · pid {} · {:.1}% CPU · {}",
            tree.label,
            tree.pid,
            tree.total_cpu(),
            format_bytes(tree.total_rss_kb() * 1024)
        );
        let rows = tree.processes.iter().map(|(depth, p)| {
            #[allow(clippy::cast_precision_loss)]
            let indent = *depth as f32 * 14.0;
            div().pl(px(indent)).child(cells(
                &[
                    (p.pid.to_string(), 60.0),
                    (format!("{:.1}%", p.cpu), 60.0),
                    (format_bytes(p.rss_kb * 1024), 80.0),
                    (p.short_command().to_owned(), 320.0),
                ],
                chrome.text_secondary,
            ))
        });
        let el = div()
            .id(id.clone())
            .debug_selector(move || selector.clone())
            .flex()
            .flex_col()
            .child(text_line(header, chrome.text_primary))
            .when(tree.processes.is_empty(), |col| {
                col.child(text_line("Process has exited.", chrome.text_muted))
            })
            .children(rows);
        with_hit_target(el, id)
    }

    fn render_logs_section(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let mut wells = div().flex().flex_wrap().gap_1();
        for file in &ui.wells_logs {
            let name = file.name.clone();
            wells = wells.child(
                stop(button(
                    chrome,
                    format!("devtools-wells-log-{}", file.name),
                    file.name.clone(),
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    let _ = view.load_devtools_logs(LogTarget::Wells(name.clone()), false, cx);
                    cx.notify();
                })),
            );
        }
        let col = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(heading("Wells logs", &chrome));
        let col = if ui.wells_logs.is_empty() {
            col.child(text_line("No Wells logs yet.", chrome.text_muted))
        } else {
            col.child(wells)
        };
        col.child(heading("Log entries", &chrome))
            .child(self.render_log_entries(cx))
            .child(text_line(
                "Add entries with `wells desktop run devtools.add_entry` or in devtools.json in the Wells config folder. Links open in your browser; Wells never fetches them.",
                chrome.text_muted,
            ))
    }

    fn render_log_entries(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let config = &self.panels.devtools.config;
        let mut row = div().flex().flex_wrap().gap_1();
        for entry in &config.log_files {
            let name = entry.name.clone();
            row = row.child(
                stop(button(
                    chrome,
                    format!("devtools-entry-{}", entry.name),
                    format!("▤ {}", entry.name),
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    let _ = view.load_devtools_logs(LogTarget::File(name.clone()), false, cx);
                    cx.notify();
                })),
            );
        }
        for link in &config.links {
            let name = link.name.clone();
            row = row.child(
                stop(button(
                    chrome,
                    format!("devtools-link-{}", link.name),
                    format!("↗ {}", link.name),
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Err(err) = view.open_devtools_link(&name) {
                        view.panels.devtools.notice = Some(err);
                    }
                    cx.notify();
                })),
            );
        }
        if config.log_files.is_empty() && config.links.is_empty() {
            return row.child(text_line("None yet.", chrome.text_muted));
        }
        row
    }

    fn render_devtools_detail(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let Some((title, load)) = &self.panels.devtools.detail else {
            return div();
        };
        let close = stop(button(chrome, "devtools-detail-close", "Close")).on_click(cx.listener(
            |view, _, _, cx| {
                view.panels.devtools.detail = None;
                cx.notify();
            },
        ));
        let body = match load {
            Load::Ready(text) => {
                let lines: Vec<String> = text.lines().map(str::to_owned).collect();
                div().child(mono_lines("devtools-detail-text", &lines, &chrome))
            }
            Load::Failed(status) => {
                div().child(self.devtools_status_line("devtools-detail-status", status))
            }
            _ => div().child(text_line("Loading…", chrome.text_muted)),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading(title.clone(), &chrome))
                    .child(close),
            )
            .child(body)
    }

    fn render_log_controls(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let filter_text = match (ui.filter.is_empty(), ui.filter_focused) {
            (true, false) => "Filter…".to_owned(),
            (_, true) => format!("{}▏", ui.filter),
            (false, false) => ui.filter.clone(),
        };
        let follow_label = if ui.follow {
            "✓ Follow"
        } else {
            "○ Follow"
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                stop(button(chrome, "devtools-log-follow", follow_label)).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.panels.devtools.follow = !view.panels.devtools.follow;
                        cx.notify();
                    },
                )),
            )
            .child(
                stop(button(chrome, "devtools-log-filter", filter_text))
                    .w(px(220.0))
                    .bg(rgb(chrome.bg_input))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.panels.devtools.filter_focused = true;
                        cx.notify();
                    })),
            )
    }

    fn render_log_viewer(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let title = ui
            .log_target
            .as_ref()
            .map(LogTarget::title)
            .unwrap_or_default();
        let body = match &ui.log_lines {
            Load::Ready(lines) => {
                let shown = filter_lines(lines, &ui.filter);
                if shown.is_empty() {
                    div().child(text_line("No matching lines.", chrome.text_muted))
                } else {
                    div().child(mono_lines("devtools-log-lines", &shown, &chrome))
                }
            }
            Load::Failed(status) => {
                div().child(self.devtools_status_line("devtools-log-status", status))
            }
            _ => div().child(text_line("Loading…", chrome.text_muted)),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading(title, &chrome))
                    .child(self.render_log_controls(cx)),
            )
            .child(body)
    }

    pub(super) fn render_devtools_panel_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.devtools;
        let kube = if ui.config.kubernetes {
            let pods = ui.snapshot.ready().and_then(|s| s.pods.as_ref().ok());
            let count = pods.map_or_else(String::new, |p| format!(" · {} pods", p.len()));
            format!("Kubernetes: {}{count}", self.kube_state_key())
        } else {
            "Kubernetes: off".to_owned()
        };
        let docker = if ui.config.docker {
            format!(
                "Docker: {}",
                ui.containers.ready().map_or_else(
                    || ui.containers.state_key().to_owned(),
                    |c| format!("{} running", c.len())
                )
            )
        } else {
            "Docker: off".to_owned()
        };
        let ports = ui.ports.ready().map_or_else(
            || ui.ports.state_key().to_owned(),
            |p| format!("{} listening", p.len()),
        );
        let cpu = ui
            .resources
            .ready()
            .and_then(|r| r.machine.cpu_percent)
            .map_or_else(|| "…".to_owned(), |c| format!("{c:.0}%"));
        div()
            .debug_selector(|| "devtools-panel".to_owned())
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(text_line(kube, chrome.text_secondary))
            .child(text_line(docker, chrome.text_secondary))
            .child(text_line(format!("Ports: {ports}"), chrome.text_secondary))
            .child(text_line(format!("CPU: {cpu}"), chrome.text_secondary))
            .child(div().flex().child(
                stop(button(chrome, "devtools-panel-open", "Open Dev Tools ⌘⇧K")).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.open_devtools(None);
                        cx.notify();
                    }),
                ),
            ))
    }
}
