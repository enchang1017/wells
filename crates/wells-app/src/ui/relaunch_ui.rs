use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{Context, WindowBounds, point, px};

use super::settings::SettingsSection;
use super::team_model::Surface;
use super::{PaneId, WellsAppView};
use crate::relaunch::{
    Overlay, Relauncher, RestartCheck, RestartDecision, RestoreManifest, SurfaceSnapshot,
    UiSnapshot, ViewParts, WindowSnapshot, decide_restart, discard_manifest, finish_manifest,
    load_manifest, missing_items, window_snapshot, write_manifest,
};

const RESTORE_TIMEOUT: Duration = Duration::from_secs(20);
const RESTORE_CHECK_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RestartPrompt {
    Confirm(Vec<String>),
    Later,
}

struct PendingRestore {
    manifest: RestoreManifest,
    deadline: Instant,
    next_check: Instant,
}

#[derive(Default)]
pub(super) struct RelaunchUi {
    relauncher: Option<Rc<dyn Relauncher>>,
    app: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    pub(super) prompt: Option<RestartPrompt>,
    pub(super) missing: Option<Vec<String>>,
    pub(super) window: Option<WindowSnapshot>,
    restore: Option<PendingRestore>,
    scrolls: BTreeMap<u64, u32>,
}

impl WellsAppView {
    pub fn enable_relaunch(
        &mut self,
        state_dir: PathBuf,
        app: Option<PathBuf>,
        relauncher: Option<Rc<dyn Relauncher>>,
    ) {
        self.relaunch.state_dir = Some(state_dir);
        self.relaunch.app = app;
        self.relaunch.relauncher = relauncher;
    }

    pub(super) fn can_relaunch(&self) -> bool {
        self.relaunch.relauncher.is_some()
            && self.relaunch.app.is_some()
            && self.relaunch.state_dir.is_some()
    }

    pub(super) fn update_installed(&mut self, cx: &mut Context<Self>) {
        if !self.can_relaunch() {
            return;
        }
        let drafts = self.capture_manifest().drafts;
        match decide_restart(&RestartCheck::new(&self.state, &drafts)) {
            RestartDecision::RestartNow => self.restart_now(cx),
            RestartDecision::Confirm(reasons) => {
                self.relaunch.prompt = Some(RestartPrompt::Confirm(reasons));
            }
        }
    }

    pub(super) fn restart_later(&mut self) {
        self.relaunch.prompt = Some(RestartPrompt::Later);
    }

    pub(super) fn restart_now(&mut self, cx: &mut Context<Self>) {
        let (Some(relauncher), Some(app), Some(dir)) = (
            self.relaunch.relauncher.clone(),
            self.relaunch.app.clone(),
            self.relaunch.state_dir.clone(),
        ) else {
            return;
        };
        self.save_layout();
        let manifest = self.capture_manifest();
        let scheduled = write_manifest(&dir, &manifest)
            .and_then(|_| relauncher.schedule(&app, std::process::id()));
        match scheduled {
            Ok(()) => relauncher.quit(cx),
            Err(err) => {
                discard_manifest(&dir);
                self.relaunch.prompt = Some(RestartPrompt::Later);
                self.state.status_banner = Some(format!("Could not restart Wells: {err}"));
            }
        }
    }

    pub(super) fn capture_manifest(&self) -> RestoreManifest {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        RestoreManifest::capture(&self.state, self.capture_view_parts(), now_ms)
    }

    fn capture_view_parts(&self) -> ViewParts {
        let mut not_restorable = Vec::new();
        let surface = match &self.surface {
            Surface::Terminal => SurfaceSnapshot::Terminal,
            Surface::Dashboard(team) => SurfaceSnapshot::Dashboard(team.clone()),
            Surface::Workflow(team) => SurfaceSnapshot::Workflow(team.clone()),
            Surface::Git(team) => SurfaceSnapshot::Git(team.clone()),
            Surface::Activity { owner, .. } => {
                not_restorable.push(format!("Activity view of {owner}"));
                SurfaceSnapshot::Terminal
            }
        };
        for (open, what) in [
            (self.space_modal.open, "Space dialog"),
            (self.tab_rename_modal.open, "Rename tab dialog"),
            (
                self.launcher.workflow_open(),
                "Workflow form in the launcher",
            ),
            (self.launcher.adopting(), "Add to team dialog"),
        ] {
            if open {
                not_restorable.push(what.to_owned());
            }
        }
        ViewParts {
            ui: UiSnapshot {
                surface,
                settings: self
                    .settings_open
                    .then(|| format!("{:?}", self.settings_section)),
                tool_popup: self.tools.popup,
                tool_team: self.tools.team.clone(),
                overlays: self.restorable_overlays(),
                folded_teams: self.folded_teams.iter().cloned().collect(),
                scroll: self.capture_scrolls(),
            },
            launcher: self.launcher.snapshot(),
            preferences: self
                .prefs_session
                .is_dirty()
                .then(|| self.prefs_session.active().clone()),
            window: self.relaunch.window,
            not_restorable,
        }
    }

    fn restorable_overlays(&self) -> std::collections::BTreeSet<Overlay> {
        [
            (self.palette.open, Overlay::Palette),
            (self.skill_open, Overlay::Skill),
            (self.agents_panel.open, Overlay::AgentsPanel),
            (self.inspector_timeline_open, Overlay::InspectorTimeline),
        ]
        .into_iter()
        .filter_map(|(open, overlay)| open.then_some(overlay))
        .collect()
    }

    fn capture_scrolls(&self) -> BTreeMap<u64, u32> {
        let line = self.terminal_line_height.max(1.0);
        let visible: std::collections::HashSet<PaneId> =
            self.state.layout.pane_ids().into_iter().collect();
        let mut out: BTreeMap<u64, u32> = self
            .relaunch
            .scrolls
            .iter()
            .filter(|(pane, _)| !visible.contains(&PaneId(**pane)))
            .map(|(pane, lines)| (*pane, *lines))
            .collect();
        for pane in self.state.layout.all_pane_ids() {
            let Some(rt) = self.panes.get(&pane) else {
                continue;
            };
            if rt.follow_tail || rt.grid.alternate_screen() {
                continue;
            }
            let max_y = rt.scroll_handle.max_offset().y.as_f32().max(0.0);
            let offset_y = rt.scroll_handle.offset().y.as_f32();
            let lines = ((max_y + offset_y) / line).round();
            if lines >= 1.0 {
                out.insert(pane.0, lines as u32);
            }
        }
        out
    }

    pub fn begin_restore(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.relaunch.state_dir.clone() else {
            return;
        };
        match load_manifest(&dir) {
            Ok(Some(manifest)) => {
                self.apply_manifest(&manifest, cx);
                let now = Instant::now();
                self.relaunch.restore = Some(PendingRestore {
                    manifest,
                    deadline: now + RESTORE_TIMEOUT,
                    next_check: now,
                });
            }
            Ok(None) => {}
            Err(err) => self.relaunch.missing = Some(vec![err]),
        }
    }

    fn apply_manifest(&mut self, manifest: &RestoreManifest, cx: &mut Context<Self>) {
        manifest.apply_to_state(&mut self.state);
        self.ensure_pane_runtimes();
        self.save_layout();
        self.sync_pane_attachments();
        let ui = &manifest.ui;
        self.surface = match &ui.surface {
            SurfaceSnapshot::Terminal => Surface::Terminal,
            SurfaceSnapshot::Dashboard(team) => Surface::Dashboard(team.clone()),
            SurfaceSnapshot::Workflow(team) => Surface::Workflow(team.clone()),
            SurfaceSnapshot::Git(team) => Surface::Git(team.clone()),
        };
        self.folded_teams = ui.folded_teams.iter().cloned().collect();
        self.relaunch.scrolls = ui.scroll.clone();
        self.apply_overlays(manifest, cx);
    }

    fn apply_overlays(&mut self, manifest: &RestoreManifest, cx: &mut Context<Self>) {
        let ui = &manifest.ui;
        if let Some(kind) = ui.tool_popup {
            self.close_overlays();
            self.tools.popup = Some(kind);
            self.tools.team.clone_from(&ui.tool_team);
            self.sync_tools(cx);
        }
        if let Some(launcher) = &manifest.drafts.launcher {
            self.restore_launcher(launcher);
        }
        if let Some(name) = &ui.settings
            && let Some(section) = SettingsSection::ALL
                .into_iter()
                .find(|s| &format!("{s:?}") == name)
        {
            self.open_settings_section(section);
        }
        if let Some(prefs) = &manifest.drafts.preferences {
            let prefs = prefs.clone();
            self.prefs_session.update_draft(|draft| *draft = prefs);
            self.preferences_metrics_dirty = true;
        }
        self.palette.open |= ui.overlays.contains(&Overlay::Palette);
        self.skill_open |= ui.overlays.contains(&Overlay::Skill);
        self.agents_panel.open |= ui.overlays.contains(&Overlay::AgentsPanel);
        self.inspector_timeline_open |= ui.overlays.contains(&Overlay::InspectorTimeline);
        manifest.drafts.apply_to_state(&mut self.state);
    }

    pub(super) fn poll_restore(&mut self) -> bool {
        let applied = self.apply_pending_scrolls();
        let now = Instant::now();
        let Some(pending) = self.relaunch.restore.as_mut() else {
            return applied;
        };
        if now < pending.next_check {
            return applied;
        }
        pending.next_check = now + RESTORE_CHECK_INTERVAL;
        let expired = now >= pending.deadline;
        if !self.state.daemon_connected && !expired {
            return applied;
        }
        let expected = pending.manifest.clone();
        let missing = missing_items(&expected, &self.capture_manifest());
        if missing.len() > expected.not_restorable.len() && !expired {
            return applied;
        }
        self.finish_restore(missing);
        true
    }

    fn finish_restore(&mut self, mut missing: Vec<String>) {
        self.relaunch.restore = None;
        if let Some(dir) = self.relaunch.state_dir.clone()
            && let Err(err) = finish_manifest(&dir, missing.is_empty())
        {
            missing.push(err);
        }
        self.relaunch.missing = (!missing.is_empty()).then_some(missing);
    }

    fn apply_pending_scrolls(&mut self) -> bool {
        if self.relaunch.scrolls.is_empty() {
            return false;
        }
        let line = self.terminal_line_height.max(1.0);
        let mut applied = Vec::new();
        for (&pane, &lines) in &self.relaunch.scrolls {
            let id = PaneId(pane);
            if !self.state.live_panes.contains_key(&id) {
                continue;
            }
            let Some(rt) = self.panes.get_mut(&id) else {
                continue;
            };
            let max_y = rt.scroll_handle.max_offset().y.as_f32();
            let distance = lines as f32 * line;
            if max_y < distance || rt.grid.alternate_screen() {
                continue;
            }
            rt.follow_tail = false;
            rt.scroll_handle
                .set_offset(point(px(0.0), px(-(max_y - distance))));
            applied.push(pane);
        }
        for pane in &applied {
            self.relaunch.scrolls.remove(pane);
        }
        !applied.is_empty()
    }

    #[cfg(test)]
    pub(super) fn check_restore_now(&mut self) {
        if let Some(pending) = self.relaunch.restore.as_mut() {
            pending.next_check = Instant::now();
        }
    }

    pub(super) fn dismiss_restore_report(&mut self) {
        self.relaunch.missing = None;
    }

    pub(super) fn restore_report_text(&self) -> Option<String> {
        let missing = self.relaunch.missing.as_ref()?;
        Some(format!(
            "Wells restarted after the update, but could not restore: {}",
            missing.join("; ")
        ))
    }

    pub(super) fn note_window_bounds(&mut self, bounds: WindowBounds) {
        self.relaunch.window = Some(window_snapshot(bounds));
    }
}
