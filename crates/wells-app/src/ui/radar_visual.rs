use gpui::{Context, Window};
use wells_core::RuntimePaths;

use super::WellsAppView;
use crate::backend::{AppBackend, AppBackendConfig};

impl WellsAppView {
    pub fn new_for_radar_visual(
        paths: RuntimePaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut config = AppBackendConfig::new(paths.clone());
        config.autostart_daemon = false;
        let backend = AppBackend::start_with_config(config);
        let mut view = Self::new_with_backend(paths, None, None, None, None, backend, window, cx);
        view.persist_layout = false;
        view.prefs_session
            .update_saved(|prefs| prefs.theme_id = crate::theme::ThemePreset::Midnight);
        view
    }

    pub fn radar_visual_seed(&mut self, cx: &mut Context<Self>) {
        self.seed_radar_fixture(wells_core::now_epoch_ms().saturating_sub(15 * 60_000));
        self.state.layout.sidebar_visible = true;
        self.state.layout.inspector_open = true;
        self.state.layout.radar_open = true;
        self.state.status_banner = None;
        cx.notify();
    }

    pub fn radar_visual_step(&mut self, step: &str, cx: &mut Context<Self>) {
        match step {
            "dashboard" => {
                self.select_destination(&super::team_model::Destination::Surface(
                    super::team_model::Surface::Dashboard(super::radar_fixture::CHILL.to_owned()),
                ));
            }
            "seen" => {
                self.show_terminal();
                self.jump_to_session(super::radar_fixture::DONE);
            }
            "all-spaces" => self.panels.radar_all_spaces = true,
            _ => {}
        }
        self.state.status_banner = None;
        cx.notify();
    }
}
