//! Applies layout profiles (F47, ADR-0034) to the window: dock visibility and sizes, dock
//! edge dragging, layout actions and hot reload of the layouts folder.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Context, CursorStyle, Div, MouseButton, MouseDownEvent, MouseMoveEvent, Stateful, Task, Window,
    div, prelude::*, px, rgb,
};

use super::{SettingsTab, WellsAppView, with_hit_target};
use crate::keymap::{ActionRegistry, ShortcutAction};
use crate::layout_profiles::{
    DirScan, DockSlot, LayoutChange, LayoutProfiles, PANEL_RADAR, ReloadOutcome, is_layout_action,
    needs_parameters, run_layout_action, scan_dir,
};

const LAYOUT_WATCH_INTERVAL: Duration = Duration::from_millis(1000);
const DOCK_HANDLE_PX: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct DockDrag {
    slot: DockSlot,
    size: f32,
}

pub(super) struct LayoutUi {
    pub(super) profiles: LayoutProfiles,
    drag: Option<DockDrag>,
    _watch: Option<Task<()>>,
}

impl LayoutUi {
    pub(super) fn new(active: Option<&str>) -> Self {
        Self {
            profiles: LayoutProfiles::load(None, active),
            drag: None,
            _watch: None,
        }
    }

    pub(super) fn warning(&self) -> Option<String> {
        let warnings = self.profiles.warnings();
        (!warnings.is_empty()).then(|| warnings.join("; "))
    }
}

impl WellsAppView {
    /// Loads user layouts from `dir` and starts watching it for changes.
    pub fn enable_layout_profiles(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        let active = self.state.layout.layout_profile.clone();
        self.layouts.profiles = LayoutProfiles::load(dir.clone(), active.as_deref());
        if let Some(warning) = self.layouts.warning() {
            self.state.status_banner = Some(format!("Layouts: {warning}"));
        }
        self.layouts._watch = dir.map(|_| Self::start_layout_watch(cx));
    }

    fn start_layout_watch(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LAYOUT_WATCH_INTERVAL).await;
                let Ok(Some(dir)) = this.update(cx, |view, _| view.layouts.profiles.dir()) else {
                    break;
                };
                let scan = cx
                    .background_executor()
                    .spawn(async move { scan_dir(&dir) })
                    .await;
                if this
                    .update(cx, |view, cx| view.apply_layout_scan(scan, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    fn apply_layout_scan(&mut self, scan: Result<DirScan, String>, cx: &mut Context<Self>) {
        let outcome = self.layouts.profiles.apply_scan(scan);
        self.finish_layout_reload(&outcome);
        if outcome.changed {
            cx.notify();
        }
    }

    /// Re-reads the layouts folder now (the watcher does this every second).
    pub fn reload_layout_profiles(&mut self) -> ReloadOutcome {
        let outcome = self.layouts.profiles.reload();
        self.finish_layout_reload(&outcome);
        outcome
    }

    fn finish_layout_reload(&mut self, outcome: &ReloadOutcome) {
        if outcome.apply_visibility {
            self.apply_layout_visibility();
        }
        if let Some(message) = &outcome.message {
            self.state.status_banner = Some(message.clone());
        }
    }

    fn apply_layout_visibility(&mut self) {
        let docks = self.layouts.profiles.active().docks.clone();
        self.state.layout.sidebar_visible = docks.left.visible;
        self.state.layout.inspector_open = docks.right.visible;
        self.remember_active_layout();
        self.request_inspector_refresh(true);
    }

    fn remember_active_layout(&mut self) {
        self.state.layout.layout_profile = Some(self.layouts.profiles.active_name().to_owned());
        self.save_layout();
    }

    pub(super) fn reveal_dock(&mut self, slot: DockSlot) {
        match slot {
            DockSlot::Left => self.state.layout.sidebar_visible = true,
            DockSlot::Right => {
                self.state.layout.inspector_open = true;
                self.request_inspector_refresh(true);
            }
            DockSlot::Bottom => {}
        }
        self.save_layout();
    }

    pub(super) fn apply_layout_result(&mut self, result: Result<LayoutChange, String>) -> bool {
        match result {
            Ok(change) => {
                if change.apply_visibility {
                    self.apply_layout_visibility();
                } else {
                    self.remember_active_layout();
                }
                if let Some(slot) = change.reveal {
                    self.reveal_dock(slot);
                }
                self.state.status_banner = Some(change.message);
                true
            }
            Err(err) => {
                self.state.status_banner = Some(format!("Layout: {err}"));
                false
            }
        }
    }

    pub(super) fn run_layout_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
    ) -> Option<Result<(), String>> {
        let panel = params.get("panel").map(|panel| panel.trim());
        if action == ShortcutAction::LayoutTogglePanel && panel == Some(PANEL_RADAR) {
            self.toggle_radar();
            return Some(Ok(()));
        }
        let result = run_layout_action(&mut self.layouts.profiles, action, params)?;
        let error = result.as_ref().err().cloned();
        self.apply_layout_result(result);
        let id = ActionRegistry::by_action(action).map_or("layout", |spec| spec.id);
        Some(error.map_or(Ok(()), |err| Err(format!("{id}: {err}"))))
    }

    pub(super) fn dispatch_layout_palette_action(&mut self, action: ShortcutAction) -> bool {
        if !is_layout_action(action) {
            return false;
        }
        let none = BTreeMap::new();
        if needs_parameters(action, &none) {
            self.open_settings();
            self.settings_tab = SettingsTab::Workspace;
            self.state.status_banner =
                Some("Pick a layout, panel or dock in Settings › Workspace › Layout".to_owned());
            return true;
        }
        let _ = self.run_layout_action(action, &none);
        true
    }

    pub(super) fn toggle_sidebar_dock(&mut self) {
        let left = &self.layouts.profiles.active().docks.left.panels;
        if !left.iter().any(|id| self.panel_renderable(id)) {
            self.state.status_banner = Some(format!(
                "Layout “{}” has no Teams panel; run layout.toggle_panel panel=teams",
                self.layouts.profiles.active_name()
            ));
            return;
        }
        self.state.layout.sidebar_visible = !self.state.layout.sidebar_visible;
        self.save_layout();
    }

    pub(super) fn dock_size(&self, slot: DockSlot) -> f32 {
        match self.layouts.drag {
            Some(drag) if drag.slot == slot => drag.size,
            _ => self.layouts.profiles.active().docks.get(slot).size,
        }
    }

    pub(super) fn dock_holds(&self, slot: DockSlot, panel: &str) -> bool {
        self.layouts
            .profiles
            .active()
            .docks
            .get(slot)
            .has_panel(panel)
    }

    pub(super) fn sidebar_shown(&self) -> bool {
        self.state.layout.sidebar_visible
            && self.dock_holds(DockSlot::Left, crate::layout_profiles::PANEL_TEAMS)
    }

    pub(super) fn render_dock_handle(
        &self,
        slot: DockSlot,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("dock-resize-{}", slot.id());
        let dragging = self.layouts.drag.is_some_and(|drag| drag.slot == slot);
        with_hit_target(
            div()
                .id(selector.clone())
                .flex_none()
                .w(px(DOCK_HANDLE_PX))
                .h_full()
                .cursor(CursorStyle::ResizeColumn)
                .when(dragging, |handle| handle.bg(rgb(chrome.accent)))
                .hover(move |handle| handle.bg(rgb(chrome.accent)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let size = view.dock_size(slot);
                        view.layouts.drag = Some(DockDrag { slot, size });
                        cx.notify();
                    }),
                ),
            selector,
        )
    }

    pub(super) fn handle_dock_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.layouts.drag else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_dock_drag(cx);
            return true;
        }
        let x = event.position.x.as_f32();
        let raw = match drag.slot {
            DockSlot::Left => x,
            DockSlot::Right => window.bounds().size.width.as_f32() - x,
            DockSlot::Bottom => drag.size,
        };
        let size = drag.slot.clamp_size(raw);
        if (size - drag.size).abs() >= 0.5 {
            self.layouts.drag = Some(DockDrag { size, ..drag });
            cx.notify();
        }
        true
    }

    pub(super) fn finish_dock_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.layouts.drag.take() else {
            return false;
        };
        let saved = self.layouts.profiles.active().docks.get(drag.slot).size;
        if (saved - drag.size).abs() >= 0.5 {
            let result = self.layouts.profiles.resize(drag.slot, drag.size.round());
            self.apply_layout_result(result);
        }
        cx.notify();
        true
    }
}
