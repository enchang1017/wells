//! Notification inbox panel (F49): collects needs-you, done, error, warning and dropped-input
//! notices, persists read state under the state folder and locates each entry's source.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, px, rgb};
use wells_core::now_epoch_ms;
use wells_protocol::AgentState;

use super::team_workspace::button;
use super::{ThemePalette, WellsAppView, with_hit_target};
use crate::attention::{AttentionAlert, UnreadReason};
use crate::desktop_diagnostics::classify_message;
use crate::layout::PaneId;
use crate::panels::{
    Inbox, InboxDraft, InboxEntry, InboxKind, InboxTarget, InboxWriter, Located, load_inbox,
    locate_target,
};
use crate::state::format_wait_duration;

#[derive(Default)]
pub(super) struct InboxUi {
    pub(super) inbox: Inbox,
    writer: Option<InboxWriter>,
    pub(super) warning: Option<String>,
    seen_warnings: BTreeMap<&'static str, String>,
    was_connected: bool,
    last_error_banner: Option<String>,
}

fn alert_kind(alert: &AttentionAlert, exited: bool) -> InboxKind {
    match (alert.reason, alert.state) {
        (_, AgentState::Error) => InboxKind::Error,
        (UnreadReason::NeedsReply, _) => InboxKind::NeedsYou,
        (UnreadReason::BackgroundDone, _) if exited => InboxKind::Exited,
        (UnreadReason::BackgroundDone, _) => InboxKind::Done,
    }
}

fn session_target(id: &str, machine: Option<&str>) -> InboxTarget {
    InboxTarget::Session {
        id: id.to_owned(),
        machine: machine.map(str::to_owned),
    }
}

impl WellsAppView {
    /// Loads the persisted inbox from `path` and writes later changes there off the UI thread.
    pub fn enable_inbox(&mut self, path: PathBuf) {
        let load = load_inbox(&path);
        self.panels.inbox.inbox = load.inbox;
        self.panels.inbox.writer = Some(InboxWriter::spawn(path));
        if let Some(warning) = load.warning {
            self.push_inbox(InboxDraft {
                kind: InboxKind::Warning,
                source: "inbox".to_owned(),
                title: warning,
                body: String::new(),
                target: InboxTarget::None,
                dedupe_key: "inbox:reset".to_owned(),
            });
        }
    }

    /// Waits until queued inbox writes reach disk.
    pub fn flush_inbox(&self) -> Result<(), String> {
        self.panels
            .inbox
            .writer
            .as_ref()
            .map_or(Ok(()), InboxWriter::flush)
    }

    #[must_use]
    pub fn inbox_unread_count(&self) -> usize {
        self.panels.inbox.inbox.unread_count()
    }

    fn persist_inbox(&mut self) {
        let Some(writer) = &self.panels.inbox.writer else {
            return;
        };
        self.panels.inbox.warning = writer.save(&self.panels.inbox.inbox).err();
    }

    pub(super) fn push_inbox(&mut self, draft: InboxDraft) {
        self.panels.inbox.inbox.push(draft, now_epoch_ms());
        self.persist_inbox();
    }

    pub(super) fn record_inbox_alert(&mut self, alert: &AttentionAlert) {
        let exited = self
            .state
            .session_by_id(&alert.session_id)
            .is_some_and(|s| s.process.is_exited());
        let kind = alert_kind(alert, exited);
        self.push_inbox(InboxDraft {
            kind,
            source: "agent".to_owned(),
            title: alert.session_name.clone(),
            body: alert.body.clone(),
            target: session_target(&alert.session_id, None),
            dedupe_key: format!("session:{}:{kind:?}", alert.session_id),
        });
    }

    pub(super) fn record_inbox_input_dropped(&mut self, pane_id: Option<PaneId>, message: &str) {
        let key = pane_id.and_then(|pane| self.state.layout.session_key_for_pane(pane));
        let target = key.as_ref().map_or(InboxTarget::None, |key| {
            session_target(&key.id, key.scope.alias())
        });
        self.push_inbox(InboxDraft {
            kind: InboxKind::InputDropped,
            source: "input".to_owned(),
            title: "Input was not sent".to_owned(),
            body: message.to_owned(),
            target,
            dedupe_key: format!("input:{}", pane_id.map_or(0, |p| p.0)),
        });
    }

    fn current_warnings(&self) -> [(&'static str, Option<String>); 5] {
        [
            ("daemon_version", self.state.daemon_version_warning.clone()),
            ("extensions", self.extension_warning()),
            ("layouts", self.layouts.warning()),
            (
                "preferences",
                self.preferences_warning.as_ref().map(|w| w.summary.clone()),
            ),
            (
                "keymap",
                self.keymap_warning.as_ref().map(|w| w.summary.clone()),
            ),
        ]
    }

    fn sample_inbox_warnings(&mut self) {
        for (source, message) in self.current_warnings() {
            let Some(message) = message else {
                self.panels.inbox.seen_warnings.remove(source);
                continue;
            };
            if self.panels.inbox.seen_warnings.get(source) == Some(&message) {
                continue;
            }
            self.panels
                .inbox
                .seen_warnings
                .insert(source, message.clone());
            self.push_inbox(InboxDraft {
                kind: InboxKind::Warning,
                source: source.to_owned(),
                title: message,
                body: String::new(),
                target: InboxTarget::None,
                dedupe_key: format!("warning:{source}"),
            });
        }
    }

    fn sample_inbox_status(&mut self) {
        let connected = self.state.daemon_connected;
        if self.panels.inbox.was_connected && !connected {
            self.push_inbox(InboxDraft {
                kind: InboxKind::Warning,
                source: "daemon".to_owned(),
                title: "Disconnected from the wells daemon".to_owned(),
                body: "Reconnecting automatically".to_owned(),
                target: InboxTarget::None,
                dedupe_key: "daemon:disconnected".to_owned(),
            });
        }
        self.panels.inbox.was_connected = connected;
        let banner = self.state.status_banner.clone();
        if banner == self.panels.inbox.last_error_banner {
            return;
        }
        self.panels.inbox.last_error_banner.clone_from(&banner);
        if let Some(message) = banner.filter(|m| classify_message(m) == "error") {
            self.push_inbox(InboxDraft {
                kind: InboxKind::Error,
                source: "status".to_owned(),
                title: message.clone(),
                body: String::new(),
                target: InboxTarget::None,
                dedupe_key: format!("status:{message}"),
            });
        }
    }

    pub(super) fn sample_inbox_sources(&mut self) {
        self.sample_inbox_warnings();
        self.sample_inbox_status();
    }

    pub(super) fn inbox_mark_all_read(&mut self) -> usize {
        let changed = self.panels.inbox.inbox.mark_all_read();
        self.persist_inbox();
        self.state.status_banner = Some(format!("Marked {changed} notification(s) read"));
        changed
    }

    pub(super) fn inbox_clear(&mut self) {
        let removed = self.panels.inbox.inbox.clear();
        self.persist_inbox();
        self.state.status_banner = Some(format!("Cleared {removed} notification(s)"));
    }

    pub(super) fn open_latest_inbox_entry(&mut self) -> Result<(), String> {
        let id = self
            .panels
            .inbox
            .inbox
            .entries()
            .iter()
            .find(|entry| !entry.read)
            .map(|entry| entry.id)
            .ok_or("no unread notifications")?;
        self.open_inbox_entry(id)
    }

    /// Marks `id` read and jumps to its source; a vanished source is reported, not opened.
    pub fn open_inbox_entry(&mut self, id: u64) -> Result<(), String> {
        let entry = self
            .panels
            .inbox
            .inbox
            .get(id)
            .cloned()
            .ok_or_else(|| format!("notification {id} no longer exists"))?;
        self.panels.inbox.inbox.mark_read(id);
        self.panels.inbox.inbox.mark_target_read(&entry.target);
        self.persist_inbox();
        let located = locate_target(&entry.target, &self.state, self.layouts.profiles.registry());
        match located {
            Located::Session(key) if key.scope.is_local() => {
                self.jump_from_notification(&key.id);
            }
            Located::Session(key) => {
                self.close_overlays();
                self.open_remote_session(key);
            }
            Located::Space(index) => self.select_workspace_space(index),
            Located::Panel(panel) => self.focus_panel(&panel)?,
            Located::Nothing => {}
            Located::Gone(message) => {
                self.state.status_banner = Some(message.clone());
                return Err(message);
            }
        }
        Ok(())
    }
}

fn kind_color(chrome: &ThemePalette, kind: InboxKind) -> u32 {
    match kind {
        InboxKind::NeedsYou | InboxKind::Warning | InboxKind::InputDropped => chrome.accent_amber,
        InboxKind::Error => chrome.accent_red,
        InboxKind::Done => chrome.accent_emerald,
        InboxKind::Exited | InboxKind::Info => chrome.text_muted,
    }
}

impl WellsAppView {
    pub(super) fn render_inbox_controls(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let unread = self.inbox_unread_count();
        let badge = with_hit_target(
            div()
                .px_2()
                .rounded_full()
                .text_xs()
                .bg(rgb(if unread > 0 {
                    chrome.accent
                } else {
                    chrome.bg_input
                }))
                .text_color(rgb(chrome.bg_canvas))
                .child(unread.to_string()),
            "inbox-badge",
        );
        let action = |id: &'static str, label: &'static str| {
            button(chrome, id, label).on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(badge)
            .child(
                action("inbox-mark-all", "Read all").on_click(cx.listener(|view, _, _, cx| {
                    view.inbox_mark_all_read();
                    cx.notify();
                })),
            )
            .child(
                action("inbox-clear", "Clear").on_click(cx.listener(|view, _, _, cx| {
                    view.inbox_clear();
                    cx.notify();
                })),
            )
    }

    pub(super) fn render_inbox_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut body = div().flex().flex_col();
        if let Some(warning) = &self.panels.inbox.warning {
            body = body.child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(rgb(chrome.accent_red))
                    .child(format!("Not saved: {warning}")),
            );
        }
        let entries = self.panels.inbox.inbox.entries();
        if entries.is_empty() {
            let empty = div()
                .px_3()
                .py_2()
                .text_xs()
                .text_color(rgb(chrome.text_muted))
                .child("No notifications");
            return body.child(with_hit_target(empty, "inbox-empty"));
        }
        let now = now_epoch_ms();
        for entry in entries {
            body = body.child(self.render_inbox_entry(entry, now, cx));
        }
        body
    }

    fn render_inbox_entry(
        &self,
        entry: &InboxEntry,
        now: u64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let located = locate_target(&entry.target, &self.state, self.layouts.profiles.registry());
        let gone = matches!(located, Located::Gone(_));
        let id = entry.id;
        let selector = format!("inbox-entry-{id}");
        let dot = div()
            .flex_none()
            .mt(px(6.0))
            .size(px(7.0))
            .rounded_full()
            .bg(rgb(if entry.read {
                chrome.bg_input
            } else {
                kind_color(&chrome, entry.kind)
            }));
        let row = div()
            .id(selector.clone())
            .flex()
            .flex_row()
            .items_start()
            .gap_2()
            .px_3()
            .py_1()
            .cursor_pointer()
            .hover(move |row| row.bg(rgb(chrome.bg_hover)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                let _ = view.open_inbox_entry(id);
                cx.notify();
            }))
            .child(dot)
            .child(entry_text(&chrome, entry, now, gone));
        with_hit_target(row, selector)
    }
}

fn entry_text(chrome: &ThemePalette, entry: &InboxEntry, now: u64, gone: bool) -> Div {
    let count = (entry.count > 1).then(|| format!(" ×{}", entry.count));
    let meta = format!(
        "{} · {} · {} ago",
        entry.kind.label(),
        entry.source,
        format_wait_duration(entry.updated_ms, now)
    );
    let title_color = if entry.read {
        chrome.text_secondary
    } else {
        chrome.text_primary
    };
    let small = |color: u32, text: String| div().text_xs().text_color(rgb(color)).child(text);
    div()
        .flex()
        .flex_col()
        .min_w(px(0.0))
        .child(div().text_sm().text_color(rgb(title_color)).child(format!(
            "{}{}",
            entry.title,
            count.unwrap_or_default()
        )))
        .when(!entry.body.is_empty(), |col| {
            col.child(small(chrome.text_secondary, entry.body.clone()))
        })
        .child(small(chrome.text_muted, meta))
        .when(gone, |col| {
            col.child(with_hit_target(
                small(chrome.accent_red, "no longer available".to_owned()),
                format!("inbox-gone-{}", entry.id),
            ))
        })
}
