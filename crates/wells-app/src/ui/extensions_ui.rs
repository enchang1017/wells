//! Runs sandboxed extensions (F48, ADR-0035) for the window: background reconcile of the
//! extensions folder, panel registration, state publishing and dock rendering.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gpui::{Context, Div, MouseButton, Subscription, Task, div, prelude::*, px, rgb};
use wells_core::extensions::{
    ExtensionHost, ExtensionStatus, ExtensionView, HostConfig, ItemStatus, PanelDecl, PanelItem,
    Phase,
};

use super::team_workspace::button;
use super::{ThemePalette, WellsAppView, with_hit_target};
use crate::extension_panels::{
    layout_state, parse_extension_panel_id, sessions_state, sync_extension_panels,
};
use crate::layout_profiles::DockSlot;

const EXTENSION_WATCH_INTERVAL: Duration = Duration::from_millis(500);
const DOCK_PANEL_MIN_PX: f32 = 120.0;

pub(super) type SharedHost = Arc<Mutex<ExtensionHost>>;

#[derive(Default)]
pub(super) struct ExtensionsUi {
    pub(super) host: Option<SharedHost>,
    pub(super) folder: Option<std::path::PathBuf>,
    pub(super) views: Vec<ExtensionView>,
    registered: BTreeSet<String>,
    pub(super) notice: Option<String>,
    _watch: Option<Task<()>>,
    _quit: Option<Subscription>,
}

pub(super) fn lock_host(host: &SharedHost) -> MutexGuard<'_, ExtensionHost> {
    host.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl WellsAppView {
    /// Starts the extension host for this window and watches the extensions folder.
    pub fn enable_extensions(&mut self, config: HostConfig, cx: &mut Context<Self>) {
        self.extensions.folder = config.paths.extensions_dir.clone();
        let host: SharedHost = Arc::new(Mutex::new(ExtensionHost::new(config)));
        self.extensions.host = Some(Arc::clone(&host));
        self.extensions._watch = Some(Self::start_extension_watch(host, cx));
        self.extensions._quit = Some(cx.on_app_quit(|view, _| {
            view.shutdown_extensions();
            async {}
        }));
    }

    fn start_extension_watch(host: SharedHost, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let shared = Arc::clone(&host);
                let views = cx
                    .background_executor()
                    .spawn(async move {
                        let mut host = lock_host(&shared);
                        host.reconcile();
                        host.views()
                    })
                    .await;
                if this
                    .update(cx, |view, cx| view.apply_extension_views(views, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor()
                    .timer(EXTENSION_WATCH_INTERVAL)
                    .await;
            }
        })
    }

    /// Reconciles extensions now (the watcher does this twice a second).
    pub fn refresh_extensions_now(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.extensions.host.clone() else {
            return;
        };
        let views = {
            let mut host = lock_host(&host);
            host.reconcile();
            host.views()
        };
        self.apply_extension_views(views, cx);
    }

    pub(super) fn shutdown_extensions(&mut self) {
        if let Some(host) = self.extensions.host.take() {
            lock_host(&host).shutdown();
        }
    }

    fn apply_extension_views(&mut self, views: Vec<ExtensionView>, cx: &mut Context<Self>) {
        self.publish_extension_state();
        if views == self.extensions.views {
            return;
        }
        let report = sync_extension_panels(
            &mut self.layouts.profiles,
            &self.extensions.registered,
            &views,
        );
        self.extensions.registered = report.registered;
        self.extensions.notice = report.errors.first().cloned();
        self.extensions.views = views;
        cx.notify();
    }

    fn publish_extension_state(&self) {
        let Some(host) = &self.extensions.host else {
            return;
        };
        let sessions = sessions_state(&self.state.sessions);
        let layout = layout_state(&self.layouts.profiles);
        let host = lock_host(host);
        host.publish_state("sessions.read", &sessions);
        host.publish_state("layout.read", &layout);
    }

    pub(super) fn with_extension_host<T>(
        &mut self,
        run: impl FnOnce(&mut ExtensionHost) -> Result<T, String>,
    ) -> Result<T, String> {
        let host = self
            .extensions
            .host
            .clone()
            .ok_or("extensions are not enabled in this window")?;
        let result = run(&mut lock_host(&host));
        let views = lock_host(&host).views();
        if views != self.extensions.views {
            let report = sync_extension_panels(
                &mut self.layouts.profiles,
                &self.extensions.registered,
                &views,
            );
            self.extensions.registered = report.registered;
            self.extensions.views = views;
        }
        result
    }

    pub(super) fn invoke_extension_action(
        &mut self,
        extension: &str,
        action: &str,
        panel: Option<&str>,
    ) -> Result<(), String> {
        let result = self.with_extension_host(|host| host.invoke(extension, action, panel, None));
        self.state.status_banner = Some(match &result {
            Ok(()) => format!("Extension {extension}: sent {action}"),
            Err(err) => format!("Extension {extension}: {err}"),
        });
        result
    }

    fn extension_panels_in(&self, slot: DockSlot) -> Vec<(String, &ExtensionView, &PanelDecl)> {
        let dock = self.layouts.profiles.active().docks.get(slot);
        let open = match slot {
            DockSlot::Left => self.state.layout.sidebar_visible,
            DockSlot::Right => self.state.layout.inspector_open,
            DockSlot::Bottom => dock.visible,
        };
        if !open {
            return Vec::new();
        }
        dock.panels
            .iter()
            .filter_map(|id| {
                let (name, panel) = parse_extension_panel_id(id)?;
                let view = self.extensions.views.iter().find(|v| v.name == name)?;
                let decl = view.manifest.as_ref()?.panel(panel)?;
                view.status.is_approved().then(|| (id.clone(), view, decl))
            })
            .collect()
    }

    pub(super) fn extension_warning(&self) -> Option<String> {
        let problems: Vec<String> = self
            .extensions
            .views
            .iter()
            .filter(|view| {
                matches!(
                    view.status,
                    ExtensionStatus::Invalid
                        | ExtensionStatus::Failed
                        | ExtensionStatus::NeedsReapproval
                )
            })
            .map(|view| {
                let detail = view.detail.clone().unwrap_or_default();
                format!("{} {}: {detail}", view.name, view.status.label())
            })
            .collect();
        (!problems.is_empty()).then(|| problems.join("; "))
    }

    pub(super) fn has_extension_panels(&self, slot: DockSlot) -> bool {
        !self.extension_panels_in(slot).is_empty()
    }

    pub(super) fn render_extension_dock(&self, slot: DockSlot, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let panels = self.extension_panels_in(slot);
        let mut column = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .bg(rgb(chrome.bg_surface))
            .border_color(rgb(chrome.border));
        column = match slot {
            DockSlot::Left => column.w(px(self.dock_size(slot))).h_full().border_r_1(),
            DockSlot::Right => column.w(px(self.dock_size(slot))).h_full().border_l_1(),
            DockSlot::Bottom => column
                .w_full()
                .h(px(self.dock_size(slot).max(DOCK_PANEL_MIN_PX)))
                .border_t_1(),
        };
        for (id, view, decl) in panels {
            column = column.child(self.render_extension_panel(&id, view, decl, cx));
        }
        column
    }
}

fn phase_color(chrome: &ThemePalette, status: ExtensionStatus) -> u32 {
    match status {
        ExtensionStatus::Running => chrome.accent_emerald,
        ExtensionStatus::Failed => chrome.accent_red,
        ExtensionStatus::Backoff | ExtensionStatus::Starting => chrome.accent_amber,
        _ => chrome.text_muted,
    }
}

fn item_color(chrome: &ThemePalette, status: Option<ItemStatus>) -> u32 {
    match status {
        Some(ItemStatus::Ok) => chrome.accent_emerald,
        Some(ItemStatus::Warn | ItemStatus::Busy) => chrome.accent_amber,
        Some(ItemStatus::Error) => chrome.accent_red,
        Some(ItemStatus::Idle) | None => chrome.text_muted,
    }
}

fn dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(7.0))
        .rounded_full()
        .bg(rgb(color))
}

impl WellsAppView {
    fn render_extension_panel(
        &self,
        id: &str,
        view: &ExtensionView,
        decl: &PanelDecl,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let runtime = view.runtime.as_ref();
        let content = runtime.and_then(|r| r.panels.get(&decl.id));
        let title = content
            .and_then(|c| c.title.clone())
            .unwrap_or_else(|| decl.title.clone());
        let failing = runtime.is_some_and(|r| matches!(r.phase, Phase::Failed | Phase::Backoff));
        let error = failing.then(|| view.detail.clone()).flatten();
        let mut body = div().flex().flex_col().gap_1().px_3().py_2();
        if let Some(error) = error {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.accent_red))
                    .child(format!("Error: {error}")),
            );
        }
        if let Some(message) = content.and_then(|c| c.message.clone()) {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(message),
            );
        }
        for item in content.map(|c| c.items.as_slice()).unwrap_or_default() {
            body = body.child(render_item(chrome, id, item));
        }
        let panel = div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(chrome.border))
            .child(self.render_extension_header(view, &title))
            .child(body)
            .child(self.render_extension_actions(id, view, decl, cx));
        with_hit_target(panel, format!("ext-panel-{id}"))
    }

    fn render_extension_header(&self, view: &ExtensionView, title: &str) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(30.0))
            .px_3()
            .bg(rgb(chrome.bg_elevated))
            .child(dot(phase_color(&chrome, view.status)))
            .child(div().flex_1().text_sm().child(title.to_owned()))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child(view.status.label()),
            )
    }

    fn render_extension_actions(
        &self,
        id: &str,
        view: &ExtensionView,
        decl: &PanelDecl,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let mut row = div().flex().flex_wrap().gap_1().px_3().pb_2();
        let Some(manifest) = &view.manifest else {
            return row;
        };
        for action in manifest.panel_actions(decl) {
            let extension = view.name.clone();
            let action_id = action.id.clone();
            let panel = decl.id.clone();
            let enabled = view.status == ExtensionStatus::Running;
            let mut control = button(
                chrome,
                format!("ext-action-{id}-{}", action.id),
                action.title.clone(),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if enabled {
                control = control.on_click(cx.listener(move |view, _, _, cx| {
                    let _ = view.invoke_extension_action(&extension, &action_id, Some(&panel));
                    cx.notify();
                }));
            }
            row = row.child(control);
        }
        row
    }
}

fn render_item(chrome: ThemePalette, panel_id: &str, item: &PanelItem) -> Div {
    let row = div()
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .child(
            div()
                .pt(px(5.0))
                .child(dot(item_color(&chrome, item.status))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.0))
                .child(div().text_sm().child(item.label.clone()))
                .when_some(item.detail.clone(), |col, detail| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(rgb(chrome.text_muted))
                            .child(detail),
                    )
                }),
        );
    with_hit_target(row, format!("ext-item-{panel_id}-{}", item.id))
}
