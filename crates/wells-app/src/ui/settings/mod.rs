mod appearance;
mod general;
mod machines;
#[cfg(test)]
mod machines_tests;
mod shortcuts;
#[cfg(test)]
pub(super) mod test_support;
#[cfg(test)]
mod tests;
mod usage;
#[cfg(feature = "gui-visual")]
mod visual;
pub(super) mod widgets;

use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, Pixels, Size, Stateful, div, point,
    prelude::*, px, rgb,
};

use super::team_workspace::button;
use super::{WellsAppView, with_hit_target};
use crate::theme::ThemePalette;

const MODAL_W: f32 = 880.0;
const MODAL_H: f32 = 600.0;
const MODAL_MARGIN: f32 = 24.0;
const NAV_W: f32 = 200.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SettingsSection {
    #[default]
    General,
    Appearance,
    Shortcuts,
    Skills,
    Layouts,
    Machines,
    Extensions,
    DevTools,
    Import,
    Usage,
    Updates,
}

impl SettingsSection {
    pub(super) const ALL: [Self; 11] = [
        Self::General,
        Self::Appearance,
        Self::Shortcuts,
        Self::Skills,
        Self::Layouts,
        Self::Machines,
        Self::Extensions,
        Self::DevTools,
        Self::Import,
        Self::Usage,
        Self::Updates,
    ];

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Shortcuts => "shortcuts",
            Self::Skills => "skills",
            Self::Layouts => "layouts",
            Self::Machines => "machines",
            Self::Extensions => "extensions",
            Self::DevTools => "devtools",
            Self::Import => "import",
            Self::Usage => "usage",
            Self::Updates => "updates",
        }
    }

    pub(super) const fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Shortcuts => "Shortcuts",
            Self::Skills => "Skills",
            Self::Layouts => "Layouts",
            Self::Machines => "Machines",
            Self::Extensions => "Extensions",
            Self::DevTools => "Dev Tools",
            Self::Import => "Import",
            Self::Usage => "Usage",
            Self::Updates => "Updates",
        }
    }

    pub(super) const fn description(self) -> &'static str {
        match self {
            Self::General => "Choose which parts of the workspace are shown.",
            Self::Appearance => "Theme, terminal text, scrolling and alerts. Changes preview live.",
            Self::Shortcuts => "Search actions and rebind their keyboard shortcuts.",
            Self::Skills => {
                "Your skills, copied into each agent's skills folder. Folders you wrote by hand are never touched."
            }
            Self::Layouts => "Saved arrangements of docks and the panels inside them.",
            Self::Machines => {
                "Remote machines for Spaces: test, rename, remove or import from SSH config."
            }
            Self::Extensions => "Sandboxed extensions run only after you approve them.",
            Self::DevTools => {
                "A read-only view of your Kubernetes cluster and local Docker containers."
            }
            Self::Import => {
                "Bring sessions and history in from other tools. Sources stay untouched."
            }
            Self::Usage => {
                "How much each AI CLI has left. Local files only unless you turn a check on."
            }
            Self::Updates => "How Wells checks for, installs and rolls back new versions.",
        }
    }

    const fn group(self) -> &'static str {
        match self {
            Self::General | Self::Appearance | Self::Shortcuts | Self::Skills | Self::Layouts => {
                "Workspace"
            }
            Self::Machines | Self::Extensions | Self::DevTools | Self::Import | Self::Usage => {
                "Integrations"
            }
            Self::Updates => "App",
        }
    }
}

pub(super) fn modal_size(viewport: Size<Pixels>) -> Size<Pixels> {
    let width = MODAL_W
        .min(viewport.width.as_f32() - 2.0 * MODAL_MARGIN)
        .max(320.0);
    let height = MODAL_H
        .min(viewport.height.as_f32() - 2.0 * MODAL_MARGIN)
        .max(260.0);
    Size {
        width: px(width),
        height: px(height),
    }
}

struct NavBadge {
    text: String,
    color: u32,
}

impl WellsAppView {
    pub(super) fn open_settings_section(&mut self, section: SettingsSection) {
        if !self.settings_open {
            self.open_settings();
        }
        self.select_settings_section(section);
    }

    pub(super) fn select_settings_section(&mut self, section: SettingsSection) {
        if self.settings_section != section {
            self.settings_page_scroll
                .set_offset(point(px(0.0), px(0.0)));
        }
        self.settings_section = section;
        self.settings_recording_action = None;
    }

    pub(super) fn render_settings(
        &mut self,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = self.theme();
        let size = modal_size(viewport);
        let modal = div()
            .id("settings-modal")
            .debug_selector(|| "settings-modal".to_owned())
            .w(size.width)
            .h(size.height)
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_lg()
            .bg(rgb(p.bg_elevated))
            .border_1()
            .border_color(rgb(p.border))
            .text_color(rgb(p.text_primary))
            .shadow_lg()
            .child(self.render_settings_header(p, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .child(self.render_settings_nav(p, cx))
                    .child(self.render_settings_page(p, cx)),
            );
        with_hit_target(modal, "settings-modal")
    }

    fn render_settings_header(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Settings"),
            )
            .child(
                button(p, "settings-close", "Close · Esc")
                    .text_color(rgb(p.text_secondary))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.cancel_preferences_and_close(window);
                        view.focus_handle.focus(window, cx);
                        cx.notify();
                    })),
            )
    }

    fn render_settings_nav(&self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let mut nav = div()
            .flex_none()
            .w(px(NAV_W))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px_2()
            .py_3()
            .bg(rgb(p.bg_surface))
            .border_r_1()
            .border_color(rgb(p.border));
        let mut last_group = "";
        for section in SettingsSection::ALL {
            if section.group() != last_group {
                last_group = section.group();
                nav = nav.child(
                    div()
                        .px_2()
                        .pt(px(if section == SettingsSection::General {
                            0.0
                        } else {
                            10.0
                        }))
                        .pb_1()
                        .text_xs()
                        .text_color(rgb(p.text_muted))
                        .child(last_group),
                );
            }
            nav = nav.child(self.render_nav_item(p, section, cx));
        }
        nav.child(div().flex_1()).child(
            div()
                .px_2()
                .text_xs()
                .text_color(rgb(p.text_muted))
                .child(format!("Wells {}", wells_core::BINARY_VERSION)),
        )
    }

    fn nav_badge(&self, p: ThemePalette, section: SettingsSection) -> Option<NavBadge> {
        match section {
            SettingsSection::Appearance if self.preferences_warning.is_some() => Some(NavBadge {
                text: "!".to_owned(),
                color: p.accent_amber,
            }),
            SettingsSection::Appearance if self.prefs_session.is_dirty() => Some(NavBadge {
                text: "Unsaved".to_owned(),
                color: p.accent,
            }),
            SettingsSection::Shortcuts => {
                let conflicts = self.keymap.conflicts().len();
                if conflicts > 0 {
                    Some(NavBadge {
                        text: conflicts.to_string(),
                        color: p.accent_red,
                    })
                } else {
                    self.keymap_warning.as_ref().map(|_| NavBadge {
                        text: "!".to_owned(),
                        color: p.accent_amber,
                    })
                }
            }
            _ => None,
        }
    }

    fn render_nav_item(
        &self,
        p: ThemePalette,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.settings_section == section;
        let id = format!("settings-nav-{}", section.id());
        let selector = id.clone();
        let item = div()
            .id(id.clone())
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .h(px(30.0))
            .px_2()
            .rounded_md()
            .border_l_2()
            .border_color(rgb(if active { p.accent } else { p.bg_surface }))
            .cursor_pointer()
            .text_sm()
            .text_color(rgb(if active {
                p.text_primary
            } else {
                p.text_secondary
            }))
            .when(active, |item| {
                item.bg(rgb(p.bg_active)).font_weight(FontWeight::MEDIUM)
            })
            .when(!active, |item| {
                item.hover(move |item| item.bg(rgb(p.bg_hover)))
            })
            .child(section.title())
            .when_some(self.nav_badge(p, section), |item, badge| {
                item.child(
                    div()
                        .flex_none()
                        .px(px(6.0))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(badge.color))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(badge.color))
                        .child(badge.text),
                )
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_settings_section(section);
                if section == SettingsSection::Skills {
                    view.refresh_skills(cx);
                }
                if section == SettingsSection::Machines {
                    view.refresh_machines();
                    view.check_space_machines(cx);
                }
                cx.notify();
            }));
        with_hit_target(
            with_hit_target(item, id),
            format!("settings-tab-{}", section.id()),
        )
    }

    fn render_settings_page(&mut self, p: ThemePalette, cx: &mut Context<Self>) -> Div {
        let section = self.settings_section;
        let page = div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px_6()
                    .pt_5()
                    .pb_4()
                    .border_b_1()
                    .border_color(rgb(p.border_subtle))
                    .child(widgets::page_header(
                        p,
                        format!("settings-page-{}", section.id()),
                        section.title(),
                        section.description(),
                    )),
            );
        match section {
            SettingsSection::Appearance => page.children(self.render_appearance_page(p, cx)),
            SettingsSection::Shortcuts => page.children(self.render_shortcuts_page(p, cx)),
            _ => {
                let body = self.render_scrolling_body(section, p, cx);
                page.child(self.settings_scroll_area(body))
            }
        }
    }

    fn render_scrolling_body(
        &mut self,
        section: SettingsSection,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match section {
            SettingsSection::General => self.render_general_page(p, cx),
            SettingsSection::Layouts => vec![self.render_layout_settings(cx).into_any_element()],
            SettingsSection::Extensions => {
                vec![self.render_extension_settings(cx).into_any_element()]
            }
            SettingsSection::DevTools => vec![self.render_devtools_settings(cx).into_any_element()],
            SettingsSection::Import => vec![
                self.render_herdr_import_settings(cx).into_any_element(),
                self.render_history_import_settings(cx).into_any_element(),
            ],
            SettingsSection::Usage => self.render_usage_page(p, cx),
            SettingsSection::Machines => self.render_machines_page(p, cx),
            SettingsSection::Skills => self.render_skills_page(p, cx),
            SettingsSection::Updates => vec![self.render_update_settings(cx).into_any_element()],
            SettingsSection::Appearance | SettingsSection::Shortcuts => Vec::new(),
        }
    }

    pub(super) fn settings_scroll_area(&self, children: Vec<AnyElement>) -> Stateful<Div> {
        div()
            .id("settings-content")
            .debug_selector(|| "settings-content".to_owned())
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.settings_page_scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .px_6()
                    .pt_4()
                    .pb_6()
                    .children(children),
            )
    }
}
