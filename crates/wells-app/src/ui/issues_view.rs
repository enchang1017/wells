//! Issue picker overlay, keyboard handling and the team header issue row (F58, ADR-0038).

use gpui::{
    Context, Div, FontWeight, KeyDownEvent, MouseButton, SharedString, Stateful, div, prelude::*,
    px, rgb,
};
use wells_core::jira::{Issue, StatusCategory, WriteIntent};

use super::team_workspace::{TextTooltip, button, ellipsis};
use super::{ThemePalette, WellsAppView, with_hit_target};

fn line(selector: &str, text: impl Into<SharedString>, color: u32) -> Stateful<Div> {
    let selector_owned = selector.to_owned();
    with_hit_target(
        div()
            .id(SharedString::from(selector_owned.clone()))
            .debug_selector(move || selector_owned.clone())
            .text_xs()
            .text_color(rgb(color))
            .child(text.into()),
        selector,
    )
}

fn status_color(chrome: &ThemePalette, category: StatusCategory) -> u32 {
    match category {
        StatusCategory::ToDo => chrome.text_secondary,
        StatusCategory::InProgress => chrome.accent,
        StatusCategory::Done => chrome.accent_emerald,
        StatusCategory::Unknown => chrome.text_muted,
    }
}

fn stop<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

impl WellsAppView {
    pub(super) fn handle_issues_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.panels.issues.open {
            return false;
        }
        cx.stop_propagation();
        let ks = &event.keystroke;
        let (key, cmd, ctrl) = (ks.key.as_str(), ks.modifiers.platform, ks.modifiers.control);
        let composing = self.panels.issues.comment.is_some();
        match (key, cmd) {
            ("escape", _) => self.escape_issues(),
            ("enter" | "return", false) if self.panels.issues.pending.is_some() => {}
            ("enter" | "return", false) if composing => self.preview_issue_comment(),
            ("enter" | "return", false) => self.search_issues(cx),
            ("up", false) if !composing => self.move_issue_selection(-1),
            ("down", false) if !composing => self.move_issue_selection(1),
            ("v", true) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.issues_insert(&text);
                }
            }
            ("backspace", false) => {
                let issues = &mut self.panels.issues;
                match issues.comment.as_mut() {
                    Some(comment) => comment.pop(),
                    None => issues.query.pop(),
                };
            }
            _ if !cmd && !ctrl => {
                let text = ks.key_char.as_deref().or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|t| !t.chars().any(char::is_control)) {
                    self.issues_insert(text);
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }

    fn escape_issues(&mut self) {
        let issues = &mut self.panels.issues;
        if issues.pending.as_ref().is_some_and(|p| !p.sending) {
            issues.pending = None;
        } else if issues.comment.is_some() {
            issues.comment = None;
        } else if issues.pending.is_none() {
            issues.close();
        }
    }

    pub(super) fn issues_insert(&mut self, text: &str) {
        let issues = &mut self.panels.issues;
        match issues.comment.as_mut() {
            Some(comment) => comment.push_str(text),
            None => issues.query.push_str(&text.replace(['\r', '\n'], " ")),
        }
    }

    fn render_issues_header(&self, chrome: ThemePalette, cx: &mut Context<Self>) -> Div {
        let issues = &self.panels.issues;
        let source = issues.session.as_ref().map_or("Jira", |s| s.source_label());
        let close = stop(button(chrome, "issues-close", "Close · Esc")).on_click(cx.listener(
            |view, _, window, cx| {
                view.panels.issues.close();
                view.focus_handle.focus(window, cx);
                cx.notify();
            },
        ));
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Issues · {source}")),
            )
            .child(close)
    }

    fn render_issues_search(&self, chrome: &ThemePalette) -> Stateful<Div> {
        let issues = &self.panels.issues;
        let query = if issues.query.is_empty() {
            "▏ Search text or an issue key — Enter (empty: assigned to me, not done)".to_owned()
        } else {
            format!("{}▏", issues.query)
        };
        let border = if issues.comment.is_some() {
            chrome.border
        } else {
            chrome.accent
        };
        line("issues-search", query, chrome.text_primary)
            .h(px(30.0))
            .px_3()
            .flex()
            .items_center()
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .border_1()
            .border_color(rgb(border))
    }

    pub(super) fn render_issues(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let body = div()
            .flex()
            .flex_row()
            .gap_3()
            .min_h(px(260.0))
            .child(self.render_issue_list(&chrome, cx))
            .child(self.render_issue_detail(&chrome, cx));
        let panel = div()
            .id("issues-modal")
            .debug_selector(|| "issues-modal".to_owned())
            .w(px(820.0))
            .max_w_full()
            .m_4()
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
            .child(self.render_issues_header(chrome, cx))
            .child(self.render_issues_search(&chrome))
            .child(body);
        let notice = self.panels.issues.notice.as_ref().map(|(text, error)| {
            let color = if *error {
                chrome.accent_red
            } else {
                chrome.text_secondary
            };
            line("issues-notice", text.clone(), color)
        });
        panel.children(notice)
    }

    fn render_issue_list(&self, chrome: &ThemePalette, cx: &mut Context<Self>) -> Div {
        let issues = &self.panels.issues;
        let mut list = div().w(px(330.0)).flex_none().flex().flex_col().gap_1();
        let list_result = match (&issues.list, issues.loading) {
            (_, true) => {
                return list.child(line("issues-state", "Loading issues…", chrome.text_muted));
            }
            (None, false) => return list,
            (Some(Err(err)), false) => {
                return list.child(line("issues-state", err.clone(), chrome.text_muted));
            }
            (Some(Ok(found)), false) => found,
        };
        if list_result.is_empty() {
            return list.child(line(
                "issues-state",
                "No matching issues",
                chrome.text_muted,
            ));
        }
        for (index, issue) in list_result.iter().enumerate() {
            let selected = issues.selected == Some(index);
            let row = stop(button(*chrome, format!("issues-row-{index}"), ""))
                .gap_2()
                .when(selected, |row| row.bg(rgb(chrome.bg_active)))
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(chrome.text_primary))
                        .child(issue.key.clone()),
                )
                .child(ellipsis(issue.summary.clone()).flex_1().min_w(px(0.0)))
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(status_color(chrome, issue.category)))
                        .child(issue.status.clone()),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.select_issue(index);
                    cx.notify();
                }));
            list = list.child(row);
        }
        list
    }

    fn render_issue_detail(&self, chrome: &ThemePalette, cx: &mut Context<Self>) -> Div {
        let issues = &self.panels.issues;
        let mut detail = div().flex_1().min_w(px(0.0)).flex().flex_col().gap_2();
        let Some(issue) = issues.selected_issue() else {
            return detail;
        };
        let assignee = issue
            .assignee
            .clone()
            .unwrap_or_else(|| "Unassigned".to_owned());
        detail = detail
            .child(line(
                "issues-detail-title",
                format!("{} · {}", issue.key, issue.summary),
                chrome.text_primary,
            ))
            .child(line(
                "issues-detail-status",
                format!("{} · {assignee}", issue.status),
                status_color(chrome, issue.category),
            ));
        let mut description = issue.description.clone();
        if issue.description_clipped {
            description.push_str("\n(description shortened — open the issue for the rest)");
        }
        if !description.is_empty() {
            detail = detail.child(
                line(
                    "issues-detail-description",
                    description,
                    chrome.text_secondary,
                )
                .max_h(px(160.0))
                .overflow_hidden(),
            );
        }
        detail = detail.child(self.render_issue_buttons(chrome, issue, cx));
        detail = detail.children(self.render_issue_transitions(chrome, cx));
        detail = detail.children(self.render_issue_comment(chrome));
        detail.children(self.render_issue_preview(chrome, cx))
    }

    fn render_issue_buttons(
        &self,
        chrome: &ThemePalette,
        issue: &Issue,
        cx: &mut Context<Self>,
    ) -> Div {
        let assign = WriteIntent::AssignToMe {
            key: issue.key.clone(),
        };
        let open_key = issue.key.clone();
        let busy = self.panels.issues.starting.is_some();
        let start = button(
            *chrome,
            "issues-start",
            if busy { "Starting…" } else { "Start ▶" },
        )
        .text_color(rgb(chrome.accent));
        let row = div().flex().flex_row().flex_wrap().gap_1();
        row.child(stop(start).on_click(cx.listener(|view, _, _, cx| {
            if let Err(err) = view.start_issue(None, cx) {
                view.panels.issues.notice = Some((err, true));
            }
            cx.notify();
        })))
        .child(
            stop(button(
                *chrome,
                "issues-start-workflow",
                "Start with workflow…",
            ))
            .on_click(cx.listener(|view, _, _, cx| {
                if let Err(err) = view.start_issue_with_workflow() {
                    view.panels.issues.notice = Some((err, true));
                }
                cx.notify();
            })),
        )
        .child(
            stop(button(*chrome, "issues-open", "Open ↗")).on_click(cx.listener(
                move |view, _, _, cx| {
                    if let Err(err) = view.open_issue_in_browser(Some(&open_key)) {
                        view.panels.issues.notice = Some((err, true));
                    }
                    cx.notify();
                },
            )),
        )
        .child(self.render_issue_write_buttons(chrome, assign, cx))
    }

    fn render_issue_write_buttons(
        &self,
        chrome: &ThemePalette,
        assign: WriteIntent,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                stop(button(*chrome, "issues-assign", "Assign to me…")).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.preview_issue_write(assign.clone());
                        cx.notify();
                    },
                )),
            )
            .child(
                stop(button(*chrome, "issues-transitions", "Transition…")).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.load_issue_transitions(cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                stop(button(*chrome, "issues-comment", "Comment…")).on_click(cx.listener(
                    |view, _, _, cx| {
                        let issues = &mut view.panels.issues;
                        issues.pending = None;
                        issues.comment = Some(String::new());
                        cx.notify();
                    },
                )),
            )
    }

    fn render_issue_transitions(
        &self,
        chrome: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let issues = &self.panels.issues;
        let key = issues.selected_issue()?.key.clone();
        let list = match issues.transitions.as_ref()? {
            Ok(list) => list,
            Err(err) => {
                return Some(div().child(line(
                    "issues-transitions-note",
                    err.clone(),
                    chrome.text_muted,
                )));
            }
        };
        let mut row = div().flex().flex_row().flex_wrap().gap_1();
        for (index, transition) in list.iter().enumerate() {
            let intent = WriteIntent::Transition {
                key: key.clone(),
                id: transition.id.clone(),
                name: transition.name.clone(),
                to_status: transition.to_status.clone(),
            };
            let label = format!("{} → {}", transition.name, transition.to_status);
            row = row.child(
                stop(button(*chrome, format!("issues-transition-{index}"), label)).on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.preview_issue_write(intent.clone());
                        cx.notify();
                    }),
                ),
            );
        }
        Some(row)
    }

    fn render_issue_comment(&self, chrome: &ThemePalette) -> Option<Stateful<Div>> {
        let text = self.panels.issues.comment.as_ref()?;
        let shown = format!("{text}▏  (Enter: preview · Esc: cancel)");
        Some(
            line("issues-comment-input", shown, chrome.text_primary)
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(chrome.bg_input))
                .border_1()
                .border_color(rgb(chrome.accent)),
        )
    }

    fn render_issue_preview(&self, chrome: &ThemePalette, cx: &mut Context<Self>) -> Option<Div> {
        let pending = self.panels.issues.pending.as_ref()?;
        let text = pending.intent.preview(None);
        let confirm = if pending.sending {
            "Sending…"
        } else {
            "Confirm"
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(chrome.accent_amber))
                .child(line(
                    "issues-preview",
                    format!("Preview — nothing is sent until you confirm:\n{text}"),
                    chrome.text_primary,
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(
                            stop(
                                button(*chrome, "issues-confirm", confirm)
                                    .text_color(rgb(chrome.accent_amber)),
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.confirm_issue_write(cx);
                                cx.notify();
                            })),
                        )
                        .child(stop(button(*chrome, "issues-cancel", "Cancel")).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.cancel_issue_write();
                                cx.notify();
                            }),
                        )),
                ),
        )
    }

    pub(super) fn render_team_issue(
        &self,
        chrome: ThemePalette,
        cwd: Option<&str>,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let key = self.branch_issue_key(cwd)?;
        let (text, color, tip) = match self.linked_issue(&key) {
            Some(Ok(issue)) => (
                issue.label(),
                status_color(&chrome, issue.category),
                format!("{} — open in the browser", issue.key),
            ),
            Some(Err(err)) => (key.clone(), chrome.text_muted, err.clone()),
            None => (key.clone(), chrome.text_muted, "Loading issue…".to_owned()),
        };
        let selector = format!("team-issue-{id}");
        let tip: SharedString = tip.into();
        Some(with_hit_target(
            ellipsis(text)
                .id(SharedString::from(selector.clone()))
                .ml(px(20.0))
                .text_xs()
                .text_color(rgb(color))
                .cursor_pointer()
                .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Err(err) = view.open_issue_in_browser(Some(&key)) {
                        view.state.status_banner = Some(err);
                    }
                    cx.notify();
                })),
            selector,
        ))
    }
}
