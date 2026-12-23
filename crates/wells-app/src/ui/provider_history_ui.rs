//! History › All (F59, ADR-0043): Wells records merged with opt-in Claude Code and Codex
//! history, read-only previews, and resume through F55's restore path after a confirm.

use std::path::{Path, PathBuf};

use gpui::{ClipboardItem, Context, Task};
use wells_core::provider_history::{
    FolderFilter, HistoryFilter, HistoryRoots, HistoryRow, PREVIEW_LIMITS, Preview, Provider,
    ProviderHistoryIndex, RowKey, SourceFilter, filter_rows, forget_index, load_index,
    load_preview, merge_rows, rescan_enabled, resume_argv, resume_shell_line, save_index,
    set_source_enabled,
};
use wells_core::{SessionRecord, now_epoch_ms};

use super::WellsAppView;
use crate::closed_tabs::{ClosedSession, PaneRestore, RestoreContext, plan_session};
use crate::keymap::ShortcutAction;
use crate::remote::MachineScope;
use crate::state::HistoryTab;

pub(super) struct ProviderHistoryUi {
    pub(super) state_dir: Option<PathBuf>,
    pub(super) roots: HistoryRoots,
    pub(super) index: ProviderHistoryIndex,
    pub(super) source: SourceFilter,
    pub(super) provider: Option<Provider>,
    pub(super) all_folders: bool,
    pub(super) selected: Option<RowKey>,
    pub(super) preview: Option<(RowKey, Preview)>,
    pub(super) confirming: Option<RowKey>,
    pub(super) notice: Option<String>,
    pub(super) scanning: bool,
    scanned_this_open: bool,
    _scan: Option<Task<()>>,
}

impl Default for ProviderHistoryUi {
    fn default() -> Self {
        Self {
            state_dir: None,
            roots: HistoryRoots::under(Path::new("/nonexistent/wells-provider-history")),
            index: ProviderHistoryIndex::default(),
            source: SourceFilter::All,
            provider: None,
            all_folders: false,
            selected: None,
            preview: None,
            confirming: None,
            notice: None,
            scanning: false,
            scanned_this_open: false,
            _scan: None,
        }
    }
}

impl ProviderHistoryUi {
    pub(super) fn new(state_dir: &Path, roots: HistoryRoots) -> Self {
        let loaded = load_index(state_dir);
        Self {
            state_dir: Some(state_dir.to_path_buf()),
            roots,
            index: loaded.index,
            notice: loaded.warning,
            ..Self::default()
        }
    }

    pub(super) fn show_prompt(&self) -> bool {
        self.state_dir.is_some() && !self.index.any_enabled() && !self.index.prompt_dismissed
    }
}

#[must_use]
pub(super) const fn is_history_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::HistoryOpen
            | ShortcutAction::HistoryImportEnable
            | ShortcutAction::HistoryForget
            | ShortcutAction::HistoryResume
    )
}

impl WellsAppView {
    pub(super) fn imported_history_title(&self, record: &SessionRecord) -> Option<String> {
        let provider = record
            .meta
            .agent_kind
            .as_ref()
            .and_then(Provider::from_agent_kind)?;
        let hash = record.meta.agent_session_hash.as_deref()?.trim();
        self.panels
            .provider_history
            .index
            .find(provider, hash)?
            .title
            .clone()
    }

    pub(super) fn merged_history_rows(&self) -> Vec<HistoryRow> {
        merge_rows(
            &self.state.history.sessions,
            &self.panels.provider_history.index.entries,
            &self.state.registry,
        )
    }

    pub(super) fn history_folder(&self) -> Option<String> {
        if self.panels.provider_history.all_folders {
            return None;
        }
        self.state.layout.active_space().default_cwd.clone()
    }

    fn history_filter(&self) -> HistoryFilter {
        let ui = &self.panels.provider_history;
        HistoryFilter {
            source: ui.source,
            provider: ui.provider,
            folder: self
                .history_folder()
                .map_or(FolderFilter::Any, FolderFilter::Under),
            query: self.state.history.query.clone(),
        }
    }

    pub(super) fn visible_history_rows(&self) -> Vec<HistoryRow> {
        let rows = self.merged_history_rows();
        filter_rows(&rows, &self.history_filter())
            .into_iter()
            .cloned()
            .collect()
    }

    pub(super) fn merged_history_count(&self) -> usize {
        self.visible_history_rows().len()
    }

    pub(super) fn selected_history_row(&self) -> Option<HistoryRow> {
        let key = self.panels.provider_history.selected.as_ref()?;
        self.merged_history_rows()
            .into_iter()
            .find(|r| &r.key == key)
    }

    pub(super) fn select_history_row(&mut self, key: RowKey) {
        let ui = &mut self.panels.provider_history;
        if ui.confirming.as_ref() != Some(&key) {
            ui.confirming = None;
        }
        ui.selected = Some(key.clone());
        let preview = self
            .selected_history_row()
            .and_then(|row| row.imported)
            .map(|entry| (key, load_preview(&entry, PREVIEW_LIMITS)));
        self.panels.provider_history.preview = preview;
    }

    pub(super) fn move_history_selection(&mut self, delta: isize) {
        let rows = self.visible_history_rows();
        if rows.is_empty() {
            return;
        }
        let current = self.panels.provider_history.selected.as_ref();
        let at = current.and_then(|key| rows.iter().position(|r| &r.key == key));
        let next = match at {
            Some(i) => i.saturating_add_signed(delta).min(rows.len() - 1),
            None => 0,
        };
        self.select_history_row(rows[next].key.clone());
    }

    pub(super) fn set_history_source(
        &mut self,
        provider: Provider,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let dir = self.history_state_dir()?;
        let index = set_source_enabled(&dir, provider, enabled)?;
        let ui = &mut self.panels.provider_history;
        ui.index = index;
        ui.notice = Some(if enabled {
            format!(
                "Importing {} history from {} (read-only).",
                provider.label(),
                ui.roots.root(provider).display()
            )
        } else {
            format!("Stopped importing {} history.", provider.label())
        });
        if enabled {
            self.start_history_scan(cx);
        }
        Ok(())
    }

    fn history_state_dir(&self) -> Result<PathBuf, String> {
        self.panels
            .provider_history
            .state_dir
            .clone()
            .ok_or_else(|| "History import is not available in this window.".to_owned())
    }

    pub(super) fn dismiss_history_prompt(&mut self) {
        let Ok(dir) = self.history_state_dir() else {
            return;
        };
        let ui = &mut self.panels.provider_history;
        ui.index.prompt_dismissed = true;
        if let Err(err) = save_index(&dir, &ui.index) {
            ui.notice = Some(err);
        }
    }

    pub(super) fn forget_imported_history(&mut self) -> Result<(), String> {
        let dir = self.history_state_dir()?;
        forget_index(&dir)?;
        let ui = &mut self.panels.provider_history;
        ui.index = ProviderHistoryIndex::default();
        ui.preview = None;
        ui.confirming = None;
        ui.notice = Some("Forgot imported history; every source is off.".to_owned());
        self.state.status_banner = ui.notice.clone();
        Ok(())
    }

    pub(super) fn tick_provider_history(&mut self, cx: &mut Context<Self>) {
        let open = self.state.history.open;
        let ui = &mut self.panels.provider_history;
        if !open {
            ui.scanned_this_open = false;
            return;
        }
        if !ui.scanned_this_open && !ui.scanning && ui.index.any_enabled() {
            self.start_history_scan(cx);
        }
    }

    pub(super) fn start_history_scan(&mut self, cx: &mut Context<Self>) {
        let Ok(dir) = self.history_state_dir() else {
            return;
        };
        let ui = &mut self.panels.provider_history;
        ui.scanning = true;
        ui.scanned_this_open = true;
        let roots = ui.roots.clone();
        ui._scan = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { rescan_enabled(&dir, &roots, now_epoch_ms()) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_history_scan(result);
                cx.notify();
            });
        }));
    }

    fn finish_history_scan(
        &mut self,
        result: Result<wells_core::provider_history::RescanReport, String>,
    ) {
        let ui = &mut self.panels.provider_history;
        ui.scanning = false;
        match result {
            Ok(report) => {
                ui.index = report.index;
                if report.warning.is_some() {
                    ui.notice = report.warning;
                }
            }
            Err(err) => ui.notice = Some(err),
        }
        if let Some(key) = self.panels.provider_history.selected.clone() {
            self.select_history_row(key);
        }
    }

    pub(super) fn history_resume_line(&self, row: &HistoryRow) -> Option<String> {
        let id = row.original_id.as_deref()?;
        let argv = resume_argv(&self.state.registry, &row.agent_kind, id)?;
        Some(resume_shell_line(row.cwd.as_deref(), &argv))
    }

    pub(super) fn copy_history_resume(&mut self, key: &RowKey, cx: &mut Context<Self>) {
        let row = self
            .merged_history_rows()
            .into_iter()
            .find(|r| &r.key == key);
        let notice = match row.as_ref().and_then(|row| self.history_resume_line(row)) {
            Some(line) => {
                cx.write_to_clipboard(ClipboardItem::new_string(line.clone()));
                format!("Copied: {line}")
            }
            None => "This session has no resume command.".to_owned(),
        };
        self.panels.provider_history.notice = Some(notice);
    }

    pub(super) fn request_history_resume(&mut self, key: RowKey) {
        self.select_history_row(key.clone());
        let label = self
            .selected_history_row()
            .map_or_else(|| key.id.clone(), |row| row.title);
        let ui = &mut self.panels.provider_history;
        ui.confirming = Some(key);
        ui.notice = Some(format!("Resume “{label}” in its folder? Click Confirm."));
    }

    pub(super) fn cancel_history_resume(&mut self) {
        let ui = &mut self.panels.provider_history;
        ui.confirming = None;
        ui.notice = None;
    }

    pub(super) fn confirm_history_resume(&mut self) {
        let Some(key) = self.panels.provider_history.confirming.take() else {
            return;
        };
        let Some(row) = self
            .merged_history_rows()
            .into_iter()
            .find(|r| r.key == key)
        else {
            self.panels.provider_history.notice =
                Some("That session is no longer in History.".to_owned());
            return;
        };
        if let Err(message) = self.resume_history_row(&row) {
            self.panels.provider_history.notice = Some(message);
        }
    }

    fn history_closed_session(&self, row: &HistoryRow) -> Result<ClosedSession, String> {
        if row.original_id.is_none() {
            return Err("This session has no provider resume id.".to_owned());
        }
        if row.cwd.as_deref().is_none_or(|c| c.trim().is_empty()) {
            return Err("This transcript does not record a folder, so Wells cannot resume it in place. Copy the resume command instead.".to_owned());
        }
        let record = row.wells.as_ref().and_then(|w| {
            self.state
                .history
                .sessions
                .iter()
                .find(|r| r.id.as_str() == w.session_id)
        });
        Ok(ClosedSession::from_history(row, record))
    }

    fn resume_history_row(&mut self, row: &HistoryRow) -> Result<(), String> {
        let session = self.history_closed_session(row)?;
        let search_path = self.restore_search_path();
        let online = self
            .link_status(&MachineScope::Local)
            .is_some_and(|status| status.accepts_input());
        let plan = plan_session(
            &session,
            &RestoreContext {
                machine: None,
                online,
                live: &self.state.sessions,
                search_path: &search_path,
                registry: &self.state.registry,
            },
        );
        match plan {
            PaneRestore::Reattach { session_id } => {
                self.state.history.close();
                self.jump_to_session(&session_id);
                self.state.status_banner =
                    Some("That conversation is already running; Wells switched to it.".to_owned());
                Ok(())
            }
            PaneRestore::Resume { params, replaces } => {
                let cwd = session.effective_cwd().to_owned();
                let pane = self.open_history_tab(&cwd);
                self.send_resume(pane, session, params, replaces);
                self.state.status_banner = Some(format!("Resuming {}", row.title));
                Ok(())
            }
            PaneRestore::Unavailable(found) => Err(found.reason.message()),
            PaneRestore::Empty => Err("Nothing to resume.".to_owned()),
        }
    }

    fn open_history_tab(&mut self, cwd: &str) -> crate::layout::PaneId {
        self.state.history.close();
        self.show_terminal();
        let matching = self.state.layout.spaces.iter().position(|space| {
            space.scope().is_local() && space.default_cwd.as_deref() == Some(cwd)
        });
        match matching {
            Some(index) => {
                self.state.layout.select_space(index);
            }
            None => self.ensure_local_space_active(),
        }
        let size = self.restore_pane_size();
        let (_, pane) = self.state.layout.new_tab(None);
        let mut rt = super::PaneRuntime {
            measured: size,
            ..super::PaneRuntime::default()
        };
        rt.grid.resize(size.0, size.1);
        self.panes.insert(pane, rt);
        self.save_layout();
        pane
    }

    pub(super) fn open_history_all(&mut self, query: Option<&str>) {
        if !self.state.history.open {
            self.toggle_history_drawer();
        }
        self.state.history.tab = HistoryTab::All;
        if let Some(query) = query {
            self.state.history.clear_query();
            self.state.history.push_str(query);
        }
    }
}
