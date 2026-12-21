//! Settings › Dev Tools (F57, ADR-0044): turn the Kubernetes and Docker sources on or
//! off. Both are off until the user enables them here, on the Dev Tools page or by action.

use gpui::{Context, Div, Stateful, div, prelude::*};

use super::WellsAppView;
use super::settings::widgets::{
    action, copy_button, detail_row, group, info_line, row, short_path, switch,
};
use crate::devtools::{DevSource, config_path};
use crate::keymap::ShortcutAction;

const fn source_description(source: DevSource) -> &'static str {
    match source {
        DevSource::Kubernetes => "Show your current kubectl context on the Dev Tools page.",
        DevSource::Docker => "Show local Docker containers on the Dev Tools page.",
    }
}

impl WellsAppView {
    pub(super) fn render_devtools_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.theme();
        let ui = &self.panels.devtools;
        let mut sources = Vec::new();
        for source in DevSource::ALL {
            let enabled = ui.config.enabled(source);
            let toggle = switch(p, format!("settings-devtools-{}", source.id()), enabled).on_click(
                cx.listener(move |view, _, _, cx| {
                    view.panels.devtools.settings_error =
                        view.set_devtools_source(source, !enabled, cx).err();
                    cx.notify();
                }),
            );
            sources.push(
                row(p, source.label(), source_description(source), toggle).into_any_element(),
            );
        }
        let shortcut = self
            .keymap
            .badge_for_action(ShortcutAction::DevToolsOpen)
            .map_or_else(String::new, |badge| format!(" · {badge}"));
        let open = action(
            p,
            "settings-devtools-open",
            format!("Open Dev Tools{shortcut}"),
        )
        .on_click(cx.listener(|view, _, _, cx| {
            view.open_devtools(None);
            cx.notify();
        }));
        let page = vec![
            row(
                p,
                "Dev Tools page",
                "Pods, containers, listening ports and logs for the sources turned on below.",
                open,
            )
            .into_any_element(),
        ];
        let path = ui.config_dir.as_deref().map(config_path);
        let config = vec![
            detail_row(
                p,
                "Config file",
                path.as_deref()
                    .map_or_else(|| "Not configured".to_owned(), short_path),
                path.map(|path| {
                    copy_button(
                        p,
                        "settings-devtools-copy-path",
                        path.display().to_string(),
                        cx,
                    )
                }),
            )
            .into_any_element(),
            detail_row(
                p,
                "Access",
                "Read-only. Wells never changes your clusters or containers.",
                None,
            )
            .into_any_element(),
        ];
        div()
            .id("settings-devtools")
            .flex()
            .flex_col()
            .gap_5()
            .when_some(ui.settings_error.clone(), |page, text| {
                page.child(info_line(p, "settings-devtools-error", p.accent_red, text))
            })
            .child(group(p, "Open", page))
            .child(group(p, "Sources", sources))
            .child(group(p, "Details", config))
    }
}
