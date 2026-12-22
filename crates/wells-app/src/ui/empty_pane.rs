use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS};

use super::WellsAppView;
use crate::layout::PaneId;

impl WellsAppView {
    pub(super) fn fill_empty_visible_panes(&mut self) -> bool {
        if !self.state.daemon_connected || self.state.layout.active_tool().is_some() {
            return false;
        }
        let empty: Vec<PaneId> = self
            .state
            .layout
            .pane_ids()
            .into_iter()
            .filter(|pane| self.pane_needs_shell(*pane))
            .collect();
        for pane in &empty {
            self.auto_shell_panes.insert(*pane);
            let cwd = self.state.layout.active_space().default_cwd.clone();
            let size = self
                .panes
                .get(pane)
                .map_or((DEFAULT_COLS, DEFAULT_ROWS), |rt| rt.measured);
            self.spawn_into_pane(*pane, cwd, size);
        }
        !empty.is_empty()
    }

    fn pane_needs_shell(&self, pane: PaneId) -> bool {
        self.state.layout.session_for_pane(pane).is_none()
            && !self.spawning_panes.contains(&pane)
            && !self.auto_shell_panes.contains(&pane)
            && !self.closed_tabs.placeholders.contains_key(&pane)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use wells_core::{RuntimePaths, pid_path_for_socket};
    use wells_test_harness::TestSandbox;

    use super::WellsAppView;

    fn open_view<'a>(
        cx: &'a mut TestAppContext,
        sandbox: &TestSandbox,
    ) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
        let paths = RuntimePaths {
            socket_path: sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(sandbox.socket_path()),
            state_dir: sandbox.state_dir().to_path_buf(),
            log_dir: sandbox.log_dir().to_path_buf(),
        };
        cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx))
    }

    #[gpui::test]
    fn an_empty_visible_pane_starts_one_shell_once_the_daemon_is_connected(
        cx: &mut TestAppContext,
    ) {
        let sandbox = TestSandbox::new().expect("sandbox");
        let (view, cx) = open_view(cx, &sandbox);
        view.update(cx, |v, _| {
            let pane = v.state.layout.focused_pane_id();
            assert!(!v.fill_empty_visible_panes(), "offline panes wait");
            assert!(v.spawning_panes.is_empty());

            v.state.daemon_connected = true;
            assert!(v.fill_empty_visible_panes());
            assert!(v.spawning_panes.contains(&pane));

            v.spawning_panes.remove(&pane);
            assert!(!v.fill_empty_visible_panes(), "a pane is filled only once");
        });
    }

    #[gpui::test]
    fn a_pane_bound_to_a_session_is_left_alone(cx: &mut TestAppContext) {
        let sandbox = TestSandbox::new().expect("sandbox");
        let (view, cx) = open_view(cx, &sandbox);
        view.update(cx, |v, _| {
            let pane = v.state.layout.focused_pane_id();
            assert!(
                v.state
                    .layout
                    .assign_session_to_pane(pane, Some("s1".to_owned()))
            );
            v.state.daemon_connected = true;
            assert!(!v.fill_empty_visible_panes());
            assert!(v.spawning_panes.is_empty());
        });
    }
}
