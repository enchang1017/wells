use gpui::Context;

use super::SettingsSection;
use crate::ui::WellsAppView;

impl WellsAppView {
    pub fn settings_visual_sections() -> Vec<&'static str> {
        SettingsSection::ALL.iter().map(|s| s.id()).collect()
    }

    pub fn settings_visual_show(&mut self, section: &str, cx: &mut Context<Self>) {
        let target = SettingsSection::ALL
            .into_iter()
            .find(|s| s.id() == section)
            .unwrap_or_default();
        self.state.status_banner = None;
        self.open_settings_section(target);
        cx.notify();
    }

    pub fn settings_visual_scroll(&mut self, y: f32, cx: &mut Context<Self>) {
        self.settings_page_scroll
            .set_offset(gpui::point(gpui::px(0.0), gpui::px(-y)));
        cx.notify();
    }
}
