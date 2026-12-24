//! Right-side Inspector body: who the agent is, how to resume it, where it works, what to do.

use gpui::{
    ClipboardItem, Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, px, rgb, rgba,
};
use wells_protocol::TeamRole;

use super::space_scope::display_folder;
use super::team_workspace::{SimpleTooltip, button};
use super::{ThemePalette, WellsAppView, session_state_badge, short_session_id, with_hit_target};
use crate::backend::BackendCommand;
use crate::state::{GitSummary, InspectorViewModel, TimelineEntry};

const GIT_PREVIEW_LINES: usize = 6;
const TIMELINE_LIMIT: usize = 10;

fn role_label(role: TeamRole, in_team: bool) -> &'static str {
    match role {
        TeamRole::Lead => "Lead",
        TeamRole::Worker if in_team => "Teammate",
        _ => "Solo",
    }
}

fn card(chrome: ThemePalette) -> Div {
    div()
        .p_3()
        .rounded_md()
        .bg(rgb(chrome.bg_elevated))
        .border_1()
        .border_color(rgb(chrome.border))
        .flex()
        .flex_col()
        .gap_2()
}

fn section_title(chrome: ThemePalette, title: &'static str) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(chrome.text_muted))
        .child(title)
}

fn action_button(id: &'static str, label: &'static str, color: u32, fill: u32) -> Stateful<Div> {
    with_hit_target(
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgba(fill))
            .border_1()
            .border_color(rgb(color))
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(color))
            .cursor_pointer()
            .hover(|s| s.opacity(0.85))
            .child(label),
        id,
    )
}

impl WellsAppView {
    pub(super) fn render_inspector_body(
        &self,
        vm: InspectorViewModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.render_inspector_identity(chrome, &vm, cx))
            .when(vm.has_native_resume, |col| {
                col.child(self.render_inspector_resume(chrome, &vm, cx))
            })
            .child(self.render_inspector_workspace(chrome, &vm))
            .child(self.render_inspector_actions(chrome, &vm, cx))
            .child(self.render_inspector_timeline(chrome, &vm.timeline, cx))
    }

    fn render_inspector_identity(
        &self,
        chrome: ThemePalette,
        vm: &InspectorViewModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let (state_label, state_color) = self
            .state
            .session_by_id(&vm.session_id)
            .map(session_state_badge)
            .unwrap_or(("Unknown", chrome.text_muted));
        let team = vm.team_name.clone().or_else(|| vm.team_id.clone());
        let mut subtitle = vec![
            vm.agent.display_name.clone(),
            role_label(vm.role, team.is_some()).to_owned(),
        ];
        if let Some(team) = &team {
            subtitle.push(team.clone());
        }
        let full_id = vm.session_id.clone();
        card(chrome)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(super::brand::icon(&vm.agent.kind, 22.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(chrome.text_primary))
                            .child(vm.display_name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(rgb(state_color))
                            .child(div().size(px(6.0)).rounded_full().bg(rgb(state_color)))
                            .child(state_label),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(subtitle.join(" · ")),
            )
            .when_some(vm.task_summary.clone(), |c, summary| {
                c.child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_primary))
                        .child(summary),
                )
            })
            .when_some(vm.first_message_warning.clone(), |c, warning| {
                c.child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.accent_red))
                        .child(warning),
                )
            })
            .child(
                div().flex().child(
                    self.apply_mono_font(
                        button(
                            chrome,
                            "inspector-copy-session-id",
                            format!("ID {} ⧉", short_session_id(&vm.session_id)),
                        )
                        .border_1()
                        .border_color(rgb(chrome.border_subtle))
                        .tooltip(|_, cx| cx.new(|_| SimpleTooltip("Copy full session ID")).into())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full_id.clone()));
                            view.state.status_banner = Some("Copied session ID".to_owned());
                            cx.notify();
                        })),
                    ),
                ),
            )
    }

    fn render_inspector_resume(
        &self,
        chrome: ThemePalette,
        vm: &InspectorViewModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let command = vm.resume_command.clone();
        card(chrome)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title(chrome, "RESUME CONVERSATION"))
                    .child(
                        button(chrome, "inspector-copy-resume-btn", "Copy")
                            .text_color(rgb(chrome.accent))
                            .tooltip(|_, cx| {
                                cx.new(|_| SimpleTooltip("Reopen this conversation later"))
                                    .into()
                            })
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                                view.state.status_banner = Some("Copied resume command".to_owned());
                                cx.notify();
                            })),
                    ),
            )
            .child(
                self.apply_mono_font(div())
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(chrome.bg_input))
                    .text_xs()
                    .text_color(rgb(chrome.text_primary))
                    .child(vm.resume_command.clone()),
            )
    }

    fn render_inspector_workspace(&self, chrome: ThemePalette, vm: &InspectorViewModel) -> Div {
        card(chrome)
            .child(section_title(chrome, "WORKSPACE"))
            .child(
                self.apply_mono_font(div())
                    .text_xs()
                    .text_color(rgb(chrome.text_primary))
                    .child(display_folder(&vm.cwd)),
            )
            .when_some(vm.worktree_path.clone(), |c, worktree| {
                c.child(
                    self.apply_mono_font(div())
                        .text_xs()
                        .text_color(rgb(chrome.accent_amber))
                        .child(format!("worktree {}", display_folder(&worktree))),
                )
            })
            .child(match &vm.git {
                Some(git) => self.render_git_summary(chrome, git),
                None => div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child("Not a git repository"),
            })
    }

    fn render_git_summary(&self, chrome: ThemePalette, git: &GitSummary) -> Div {
        let branch = git.branch.clone().unwrap_or_else(|| "detached".to_owned());
        let (status, color) = if git.dirty_count == 0 {
            ("clean".to_owned(), chrome.accent_emerald)
        } else {
            (format!("{} changed", git.dirty_count), chrome.accent_amber)
        };
        let preview: Vec<&str> = git.short_status.lines().take(GIT_PREVIEW_LINES).collect();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        self.apply_mono_font(div())
                            .text_xs()
                            .text_color(rgb(chrome.accent))
                            .child(format!("⎇ {branch}")),
                    )
                    .child(div().text_xs().text_color(rgb(color)).child(status)),
            )
            .when(!preview.is_empty(), |col| {
                col.child(
                    self.apply_mono_font(div())
                        .p_2()
                        .rounded_sm()
                        .bg(rgb(chrome.bg_input))
                        .text_xs()
                        .text_color(rgb(chrome.text_secondary))
                        .child(preview.join("\n")),
                )
            })
    }

    fn render_inspector_actions(
        &self,
        chrome: ThemePalette,
        vm: &InspectorViewModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = vm.session_id.clone();
        let row = div().flex().flex_wrap().gap_2();
        if !vm.process_running {
            let revive_id = id.clone();
            return row
                .child(
                    action_button(
                        "inspector-revive-btn",
                        "Revive",
                        chrome.accent_emerald,
                        0x34D39922,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.backend.send(BackendCommand::ReviveSession {
                            session_id: revive_id.clone(),
                        });
                        cx.notify();
                    })),
                )
                .child(
                    action_button(
                        "inspector-kill-btn",
                        "Remove",
                        chrome.accent_red,
                        0xF8717122,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.backend.send(BackendCommand::Remove {
                            target: id.clone(),
                            force: false,
                        });
                        cx.notify();
                    })),
                );
        }
        let adopt = (vm.team_id.is_none()).then(|| (id.clone(), vm.cwd.clone()));
        let promote = vm
            .can_promote_lead
            .then(|| (vm.team_id.clone().unwrap_or_default(), id.clone()));
        row.when_some(promote, |row, (team_id, target)| {
            row.child(
                action_button(
                    "inspector-promote-btn",
                    "★ Make Lead",
                    chrome.accent_gold,
                    0xFBBF2422,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.backend.send(BackendCommand::PromoteLead {
                        team_id: team_id.clone(),
                        target: target.clone(),
                    });
                    cx.notify();
                })),
            )
        })
        .when_some(adopt, |row, (session_id, cwd)| {
            row.child(
                action_button(
                    "inspector-adopt-team-btn",
                    "Add to Team",
                    chrome.accent,
                    (chrome.accent << 8) | 0x22,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.open_adopt_launcher(session_id.clone(), cwd.clone());
                    cx.notify();
                })),
            )
        })
        .child(
            action_button("inspector-kill-btn", "Kill", chrome.accent_red, 0xF8717122).on_click(
                cx.listener(move |view, _, _, cx| {
                    view.send_kill_session(id.clone());
                    cx.notify();
                }),
            ),
        )
    }

    fn render_inspector_timeline(
        &self,
        chrome: ThemePalette,
        timeline: &[TimelineEntry],
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.inspector_timeline_open;
        let header: SharedString = format!(
            "{} ACTIVITY ({})",
            if open { "▾" } else { "▸" },
            timeline.len()
        )
        .into();
        let rows = timeline.iter().rev().take(TIMELINE_LIMIT).map(|entry| {
            div()
                .flex()
                .flex_col()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(rgb(chrome.bg_input))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.text_primary))
                        .child(entry.label.clone()),
                )
                .when_some(entry.detail.clone(), |row, detail| {
                    row.child(
                        div()
                            .text_xs()
                            .text_color(rgb(chrome.text_muted))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(detail),
                    )
                })
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(with_hit_target(
                div()
                    .id("inspector-timeline-toggle")
                    .debug_selector(|| "inspector-timeline-toggle".to_owned())
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chrome.text_muted))
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.inspector_timeline_open = !view.inspector_timeline_open;
                        cx.notify();
                    }))
                    .child(header),
                "inspector-timeline-toggle",
            ))
            .when(open, |col| col.children(rows))
    }
}
