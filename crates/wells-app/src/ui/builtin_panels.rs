//! State and actions shared by the built-in panels (F49, ADR-0036): collapse state, the
//! `panel.focus` action and the per-frame refresh of git, output and inbox sources.

use std::collections::{BTreeMap, BTreeSet};

use gpui::Context;

use super::inbox_ui::InboxUi;
use super::issues_ui::IssuesUi;
use super::review_ui::ReviewUi;
use super::work_panels::{GitView, OutputView};
use super::{SettingsTab, WellsAppView};
use crate::keymap::ShortcutAction;
use crate::layout_profiles::{BUILTIN_PANEL_IDS, DockSlot, PANEL_RADAR};
use crate::panels::AgentListFilter;

#[derive(Default)]
pub(super) struct PanelsUi {
    pub(super) collapsed: BTreeSet<String>,
    pub(super) agent_filter: AgentListFilter,
    pub(super) git: GitView,
    pub(super) output: OutputView,
    pub(super) inbox: InboxUi,
    pub(super) review: ReviewUi,
    pub(super) issues: IssuesUi,
    pub(super) workbench: super::git_view::GitWorkbench,
    pub(super) provider_history: super::provider_history_ui::ProviderHistoryUi,
    pub(super) devtools: super::devtools_ui::DevToolsUi,
    pub(super) radar_all_spaces: bool,
}

impl PanelsUi {
    pub(super) fn with_options(
        options: crate::review::ReviewOptions,
        state_dir: &std::path::Path,
        log_dir: &std::path::Path,
    ) -> Self {
        let env = wells_core::jira::JiraEnv {
            search_path: options.search_path.clone(),
            ..wells_core::jira::JiraEnv::default()
        };
        let ledger = wells_core::jira::WriteLedger::default_path(state_dir);
        let mut panels = Self {
            issues: IssuesUi::new(env, Some(ledger)),
            provider_history: super::provider_history_ui::ProviderHistoryUi::new(
                state_dir,
                wells_core::provider_history::HistoryRoots::from_env(),
            ),
            devtools: super::devtools_ui::DevToolsUi::new(
                wells_core::jira::default_config_dir(),
                log_dir,
            ),
            ..Self::default()
        };
        panels.review.options = options;
        panels
    }
}

#[must_use]
pub(super) const fn is_panel_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::PanelFocus
            | ShortcutAction::InboxMarkAllRead
            | ShortcutAction::InboxClear
            | ShortcutAction::InboxOpenLatest
    )
}

impl WellsAppView {
    pub(super) fn panel_renderable(&self, id: &str) -> bool {
        BUILTIN_PANEL_IDS.contains(&id) || self.extension_panel(id).is_some()
    }

    pub(super) fn dock_open(&self, slot: DockSlot) -> bool {
        match slot {
            DockSlot::Left => self.state.layout.sidebar_visible,
            DockSlot::Right => self.state.layout.inspector_open,
            DockSlot::Bottom => self.layouts.profiles.active().docks.bottom.visible,
        }
    }

    /// Panels the dock draws right now, in layout order.
    pub(super) fn dock_panels(&self, slot: DockSlot) -> Vec<String> {
        if !self.dock_open(slot) {
            return Vec::new();
        }
        self.layouts
            .profiles
            .active()
            .docks
            .get(slot)
            .panels
            .iter()
            .filter(|id| id.as_str() != PANEL_RADAR && self.panel_renderable(id))
            .cloned()
            .collect()
    }

    pub(super) fn panel_visible(&self, id: &str) -> bool {
        DockSlot::ALL
            .into_iter()
            .any(|slot| self.dock_panels(slot).iter().any(|p| p == id))
    }

    pub(super) fn toggle_panel_collapsed(&mut self, id: &str) {
        if !self.panels.collapsed.remove(id) {
            self.panels.collapsed.insert(id.to_owned());
        }
    }

    /// Shows `id` (adding it to its default dock if needed), reveals its dock and expands it.
    pub fn focus_panel(&mut self, id: &str) -> Result<(), String> {
        let id = id.trim();
        if id == PANEL_RADAR {
            self.set_radar_open(true);
            return Ok(());
        }
        let title = self
            .layouts
            .profiles
            .registry()
            .get(id)
            .map(|spec| spec.title.clone())
            .ok_or_else(|| {
                format!(
                    "unknown panel `{id}` (known: {})",
                    self.layouts.profiles.registry().known_ids()
                )
            })?;
        let slot = self.layouts.profiles.active().docks.dock_of(id);
        let result = match slot {
            None => self.layouts.profiles.toggle_panel(id, None),
            Some(DockSlot::Bottom) => self.layouts.profiles.show_dock(DockSlot::Bottom),
            Some(slot) => {
                self.reveal_dock(slot);
                Ok(crate::layout_profiles::LayoutChange::default())
            }
        };
        let added = slot.is_none();
        if !self.apply_layout_result(result) {
            return Err(self.state.status_banner.clone().unwrap_or_default());
        }
        self.panels.collapsed.remove(id);
        if !added {
            let text = format!("Showing {title}");
            let now = std::time::Instant::now();
            self.state.flash_banner(&text, super::FLASH_BANNER_TTL, now);
        }
        Ok(())
    }

    pub(super) fn run_panel_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
    ) -> Option<Result<(), String>> {
        let result = match action {
            ShortcutAction::PanelFocus => self.focus_panel(params.get("panel")?),
            ShortcutAction::InboxMarkAllRead => {
                self.inbox_mark_all_read();
                Ok(())
            }
            ShortcutAction::InboxClear => {
                self.inbox_clear();
                Ok(())
            }
            ShortcutAction::InboxOpenLatest => self.open_latest_inbox_entry(),
            _ => return None,
        };
        let id = crate::keymap::ActionRegistry::by_action(action).map_or("panel", |s| s.id);
        Some(result.map_err(|err| format!("{id}: {err}")))
    }

    pub(super) fn dispatch_panel_palette_action(&mut self, action: ShortcutAction) -> bool {
        if !is_panel_action(action) {
            return false;
        }
        if action == ShortcutAction::PanelFocus {
            self.open_settings();
            self.settings_tab = SettingsTab::Workspace;
            self.state.status_banner =
                Some("Pick a panel in Settings › Workspace › Layout".to_owned());
            return true;
        }
        if let Some(Err(err)) = self.run_panel_action(action, &BTreeMap::new()) {
            self.state.status_banner = Some(err);
        }
        true
    }

    /// Per-frame refresh: starts background loads for visible panels and samples inbox sources.
    pub(super) fn tick_panels(&mut self, cx: &mut Context<Self>) {
        self.sample_inbox_sources();
        self.tick_provider_history(cx);
        self.tick_devtools(cx);
        self.refresh_git_panel(false, cx);
        self.refresh_jira_availability();
        if self.panel_visible(crate::layout_profiles::PANEL_GIT) {
            self.refresh_review(false, cx);
        }
        if self.git_view_open() {
            self.refresh_git_workbench(false, cx);
        }
        if self.panel_visible(crate::layout_profiles::PANEL_TEAMS) {
            self.refresh_sidebar_branches(cx);
            self.refresh_linked_issues(cx);
        }
        if self.panel_visible(crate::layout_profiles::PANEL_OUTPUT) {
            self.refresh_output_panel(false);
        }
    }
}
