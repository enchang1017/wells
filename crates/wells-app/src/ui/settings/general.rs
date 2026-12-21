use gpui::{AnyElement, Context, prelude::*};

use super::super::WellsAppView;
use super::widgets::{group, layout_switch_row, notice};
use crate::theme::ThemePalette;

impl WellsAppView {
    pub(super) fn render_general_page(
        &self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let layout = &self.state.layout;
        let panels = vec![
            layout_switch_row(
                p,
                "settings-sidebar",
                "Team sidebar",
                "The list of teams and agents on the left.",
                layout.sidebar_visible,
                cx,
                |view| view.state.layout.sidebar_visible = !view.state.layout.sidebar_visible,
            ),
            layout_switch_row(
                p,
                "settings-inspector",
                "Agent inspector",
                "Details for the selected agent on the right.",
                layout.inspector_open,
                cx,
                |view| view.toggle_inspector(),
            ),
            layout_switch_row(
                p,
                "settings-radar",
                "Radar",
                "A side panel showing which agents need you across teams.",
                layout.radar_open,
                cx,
                |view| view.state.layout.radar_open = !view.state.layout.radar_open,
            ),
        ];
        let density = vec![layout_switch_row(
            p,
            "settings-compact",
            "Compact controls",
            "Smaller buttons and tighter spacing in the workspace chrome.",
            layout.compact_mode,
            cx,
            |view| view.state.layout.compact_mode = !view.state.layout.compact_mode,
        )];
        let mut page = self.general_warnings(p);
        page.push(group(p, "Panels", panels).into_any_element());
        page.push(group(p, "Density", density).into_any_element());
        page
    }

    fn general_warnings(&self, p: ThemePalette) -> Vec<AnyElement> {
        let mut warnings = Vec::new();
        if let Some(warning) = &self.preferences_warning {
            warnings.push(
                notice(
                    p,
                    "settings-prefs-warning-summary",
                    p.accent_amber,
                    warning.summary.clone(),
                    Some("Open Appearance to review and save a repaired file.".to_owned()),
                )
                .into_any_element(),
            );
        }
        if let Some(warning) = &self.keymap_warning {
            warnings.push(
                notice(
                    p,
                    "settings-keymap-warning-summary",
                    p.accent_amber,
                    warning.summary.clone(),
                    Some("Open Shortcuts to review or reset the keymap.".to_owned()),
                )
                .into_any_element(),
            );
        }
        warnings
    }
}
