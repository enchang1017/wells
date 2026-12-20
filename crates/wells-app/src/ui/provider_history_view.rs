//! History › All rendering (F59): import prompt, filters, merged rows and the read-only detail.

use gpui::{Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px, rgb, rgba};
use wells_core::provider_history::{
    HistoryRow, Preview, Provider, SourceFilter, format_utc_minutes,
};

use super::WellsAppView;
use super::team_workspace::button;

fn short(id: &str) -> String {
    id.chars().take(12).collect()
}

impl WellsAppView {
    pub(super) fn render_merged_history(&self, cx: &mut Context<Self>) -> Div {
        let rows = self.visible_history_rows();
        let selected = self.selected_history_row();
        let detail = match selected {
            Some(row) => div()
                .flex_1()
                .min_w(px(0.0))
                .child(self.render_history_detail(&row, cx)),
            None => self.muted("Select a session to see where it came from and preview it."),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(self.panels.provider_history.show_prompt(), |col| {
                col.child(self.render_import_prompt(cx))
            })
            .child(self.render_history_filters(cx))
            .when_some(
                self.panels.provider_history.notice.clone(),
                |col, notice| {
                    col.child(
                        div()
                            .id("history-notice")
                            .debug_selector(|| "history-notice".to_owned())
                            .text_xs()
                            .text_color(rgb(self.workspace_chrome().accent_amber))
                            .child(notice),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .items_start()
                    .child(self.render_history_rows(&rows, cx))
                    .child(detail),
            )
    }

    fn muted(&self, text: impl Into<String>) -> Div {
        div()
            .flex_1()
            .min_w(px(0.0))
            .text_xs()
            .text_color(rgb(self.workspace_chrome().text_muted))
            .child(text.into())
    }

    fn import_prompt_actions(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut actions = div().flex().flex_row().gap_2();
        for provider in Provider::ALL {
            actions = actions.child(
                button(
                    chrome,
                    format!("history-import-{}", provider.id()),
                    format!("Import {}", provider.label()),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Err(err) = view.set_history_source(provider, true, cx) {
                        view.panels.provider_history.notice = Some(err);
                    }
                    cx.notify();
                })),
            );
        }
        actions.child(
            button(chrome, "history-import-dismiss", "Not now").on_click(cx.listener(
                |view, _, _, cx| {
                    view.dismiss_history_prompt();
                    cx.notify();
                },
            )),
        )
    }

    fn render_import_prompt(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let actions = self.import_prompt_actions(cx);
        let roots = &self.panels.provider_history.roots;
        div()
            .id("history-import-prompt")
            .debug_selector(|| "history-import-prompt".to_owned())
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(chrome.accent))
            .bg(rgb(chrome.bg_input))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chrome.text_primary))
                    .child("Also show sessions you ran outside Wells?"),
            )
            .child(self.muted(format!(
                "Wells can read Claude Code ({}) and Codex ({}) history. It only reads, never changes those folders, and keeps just an index (ids, titles, folders, times). Nothing is read until you choose.",
                roots.claude.display(),
                roots.codex.display()
            )))
            .child(actions)
    }

    fn render_history_filters(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let ui = &self.panels.provider_history;
        let mut bar = div().flex().flex_row().flex_wrap().items_center().gap_1();
        for source in SourceFilter::ALL {
            let on = ui.source == source;
            bar = bar.child(
                self.chip(
                    format!("history-source-{}", source.label()),
                    source.label(),
                    on,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.panels.provider_history.source = source;
                    cx.notify();
                })),
            );
        }
        bar = bar.child(div().w(px(8.0)));
        let providers = [(None, "any", "Any agent")]
            .into_iter()
            .chain(Provider::ALL.map(|p| (Some(p), p.id(), p.label())));
        for (provider, id, label) in providers {
            let on = ui.provider == provider;
            bar = bar.child(
                self.chip(format!("history-provider-{id}"), label, on)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.panels.provider_history.provider = provider;
                        cx.notify();
                    })),
            );
        }
        let folder = self
            .history_folder()
            .map_or_else(|| "All folders".to_owned(), |f| format!("Folder: {f}"));
        bar.child(div().w(px(8.0)))
            .child(
                button(chrome, "history-folder-toggle", folder).on_click(cx.listener(
                    |view, _, _, cx| {
                        let ui = &mut view.panels.provider_history;
                        ui.all_folders = !ui.all_folders;
                        cx.notify();
                    },
                )),
            )
            .when(ui.scanning, |bar| {
                bar.child(self.muted("Reading imported history…"))
            })
    }

    fn chip(&self, id: String, label: &str, on: bool) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        button(chrome, id, label.to_owned())
            .border_1()
            .border_color(rgb(if on { chrome.accent } else { chrome.border }))
            .when(on, |chip| {
                chip.bg(rgb(chrome.bg_active))
                    .text_color(rgb(chrome.accent))
            })
    }

    fn render_history_rows(&self, rows: &[HistoryRow], cx: &mut Context<Self>) -> Div {
        let mut list = div().w(px(420.0)).flex_none().flex().flex_col().gap_1();
        if rows.is_empty() {
            return list.child(self.muted(
                "No sessions match. Try All folders, another source, or a shorter search.",
            ));
        }
        for row in rows.iter().take(200) {
            list = list.child(self.render_history_row(row, cx));
        }
        list
    }

    fn badge(&self, label: &str) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .px_1()
            .rounded_sm()
            .border_1()
            .border_color(rgb(chrome.border))
            .bg(rgb(chrome.bg_elevated))
            .text_xs()
            .text_color(rgb(chrome.text_secondary))
            .child(label.to_owned())
    }

    fn history_row_header(&self, row: &HistoryRow) -> Div {
        let chrome = self.workspace_chrome();
        let warn = row
            .imported
            .as_ref()
            .is_some_and(|i| i.status.note().is_some() || !i.path.exists());
        let mut header = div().flex().flex_row().gap_1().items_center();
        for label in row.badges() {
            header = header.child(self.badge(label));
        }
        header
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chrome.text_primary))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(row.title.clone()),
            )
            .when(warn, |r| {
                r.child(
                    div()
                        .text_xs()
                        .text_color(rgb(chrome.accent_amber))
                        .child("!"),
                )
            })
    }

    fn render_history_row(&self, row: &HistoryRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selected = self.panels.provider_history.selected.as_ref() == Some(&row.key);
        let key = row.key.clone();
        let header = self.history_row_header(row);
        let selector = format!("hist-row-{}", row.handle());
        super::with_hit_target(
            div()
                .id(gpui::SharedString::from(selector.clone()))
                .debug_selector({
                    let selector = selector.clone();
                    move || selector.clone()
                })
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(if selected {
                    chrome.accent
                } else {
                    chrome.border
                }))
                .bg(rgb(if selected {
                    chrome.bg_active
                } else {
                    chrome.bg_input
                }))
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap_1()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.select_history_row(key.clone());
                    cx.notify();
                }))
                .child(header)
                .child(self.muted(format!(
                    "{} · {} · {}",
                    row.agent_kind,
                    format_utc_minutes(row.last_activity_ms),
                    row.cwd.as_deref().unwrap_or("folder unknown")
                ))),
            selector,
        )
    }

    fn history_facts(row: &HistoryRow, preview: Option<&Preview>) -> (Vec<String>, Vec<String>) {
        let mut facts = vec![format!(
            "{} · {}",
            row.agent_kind,
            row.original_id
                .as_deref()
                .map_or_else(|| "no resume id".to_owned(), short)
        )];
        facts.push(format!(
            "Folder: {}",
            row.cwd.as_deref().unwrap_or("not recorded")
        ));
        facts.push(format!(
            "Last activity: {}",
            format_utc_minutes(row.last_activity_ms)
        ));
        let mut notes = Vec::new();
        if let Some(wells) = &row.wells {
            facts.push(format!("Wells session {}", short(&wells.session_id)));
        }
        if let Some(entry) = &row.imported {
            facts.push(format!("Source: {}", entry.path.display()));
            let model = entry.model.as_deref().unwrap_or("model unknown");
            facts.push(format!("{model} · format {}", entry.format));
            notes.extend(entry.status.note());
        }
        if row.cwd.is_none() {
            notes.push(
                "The transcript does not record its folder; Resume is unavailable.".to_owned(),
            );
        }
        if let Some(preview) = preview {
            notes.extend(preview.notes.iter().cloned());
        }
        notes.dedup();
        (facts, notes)
    }

    fn render_history_detail(&self, row: &HistoryRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let preview = self
            .panels
            .provider_history
            .preview
            .as_ref()
            .filter(|(key, _)| key == &row.key)
            .map(|(_, preview)| preview);
        let (facts, notes) = Self::history_facts(row, preview);
        let mut detail = div()
            .id("history-detail")
            .debug_selector(|| "history-detail".to_owned())
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chrome.text_primary))
                    .child(row.title.clone()),
            );
        for fact in facts {
            detail = detail.child(self.muted(fact));
        }
        for note in notes {
            detail = detail.child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.accent_amber))
                    .child(note),
            );
        }
        detail
            .child(self.render_history_buttons(row, cx))
            .when_some(preview, |detail, preview| {
                detail.child(self.render_history_preview(preview))
            })
    }

    fn render_history_preview(&self, preview: &Preview) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let mut col = div()
            .id("history-preview")
            .debug_selector(|| "history-preview".to_owned())
            .mt_1()
            .p_2()
            .rounded_md()
            .bg(rgba(chrome.overlay_scrim))
            .flex()
            .flex_col()
            .gap_1()
            .child(self.muted("Read-only preview (secrets masked)"));
        for message in &preview.messages {
            col = col.child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(format!("{}: {}", message.role, message.text)),
            );
        }
        if preview.truncated {
            col = col.child(self.muted("… preview shortened"));
        }
        col
    }

    fn confirm_buttons(&self, cx: &mut Context<Self>) -> [Stateful<Div>; 2] {
        let chrome = self.workspace_chrome();
        [
            button(chrome, "history-resume-confirm", "Confirm resume").on_click(cx.listener(
                |view, _, _, cx| {
                    view.confirm_history_resume();
                    cx.notify();
                },
            )),
            button(chrome, "history-resume-cancel", "Cancel").on_click(cx.listener(
                |view, _, _, cx| {
                    view.cancel_history_resume();
                    cx.notify();
                },
            )),
        ]
    }

    fn render_history_buttons(&self, row: &HistoryRow, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let key = row.key.clone();
        let confirming = self.panels.provider_history.confirming.as_ref() == Some(&key);
        let resumable = row.original_id.is_some() && self.history_resume_line(row).is_some();
        let mut bar = div().flex().flex_row().gap_2().mt_1();
        if resumable && confirming {
            bar = bar.children(self.confirm_buttons(cx));
        } else if resumable {
            let resume_key = key.clone();
            bar = bar.child(
                button(chrome, "history-resume", "Resume…").on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.request_history_resume(resume_key.clone());
                        cx.notify();
                    },
                )),
            );
        }
        if resumable {
            bar = bar.child(
                button(chrome, "history-copy-resume", "Copy resume command").on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.copy_history_resume(&key, cx);
                        cx.notify();
                    },
                )),
            );
        }
        bar.when(!resumable, |bar| {
            bar.child(self.muted(match &row.wells {
                Some(_) => "No provider resume id; use the Sessions tab to revive it.",
                None => "No resume command is known for this session.",
            }))
        })
    }
}
