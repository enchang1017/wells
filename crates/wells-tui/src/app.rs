//! Interactive terminal lifecycle (`TerminalGuard`) and main event loop (`run_dashboard`).

use std::future::Future;
use std::io::{self, ErrorKind, IsTerminal};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{self, MissedTickBehavior};
use wells_core::{CoreError, RuntimePaths, ensure_running, now_epoch_ms};

use crate::driver::{ControllerUpdate, DashboardController};
use crate::state::Action;
use crate::ui;

const INPUT_POLL_INTERVAL: Duration = Duration::from_millis(25);
const PREVIEW_REFRESH_INTERVAL: Duration = Duration::from_millis(400);

/// RAII terminal guard that enables raw mode + alternate screen and ALWAYS restores the terminal
/// on normal exit, explicit [`Self::suspend`], or panic unwind.
pub struct TerminalGuard {
    active: bool,
    enter_fn: fn() -> io::Result<()>,
    leave_fn: fn() -> io::Result<()>,
}

impl TerminalGuard {
    /// Enters raw mode and switches stdout into the alternate screen buffer.
    pub fn enter() -> io::Result<Self> {
        Self::enter_with(enter_terminal, leave_terminal)
    }

    fn enter_with(
        enter_fn: fn() -> io::Result<()>,
        leave_fn: fn() -> io::Result<()>,
    ) -> io::Result<Self> {
        enter_fn()?;
        Ok(Self {
            active: true,
            enter_fn,
            leave_fn,
        })
    }

    /// Returns `true` when raw mode and the alternate screen are currently active.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Idempotently leaves the alternate screen, shows the cursor, and disables raw mode.
    pub fn suspend(&mut self) {
        if self.active {
            self.active = false;
            let _ = (self.leave_fn)();
        }
    }

    /// Re-enters raw mode and the alternate screen after a suspended sub-interaction (e.g. attach).
    pub fn resume(&mut self) -> io::Result<()> {
        if !self.active {
            (self.enter_fn)()?;
            self.active = true;
        }
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.suspend();
    }
}

fn enter_terminal() -> io::Result<()> {
    enable_raw_mode()?;
    if let Err(err) = execute!(io::stdout(), EnterAlternateScreen, Hide) {
        let _ = disable_raw_mode();
        return Err(err);
    }
    Ok(())
}

fn leave_terminal() -> io::Result<()> {
    let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
    disable_raw_mode()
}

/// Runs the interactive `wells` terminal dashboard until the user quits (`q` / `Ctrl-C`) or a
/// termination signal arrives.
///
/// Before invoking `attach_fn(paths, session_id)`, the dashboard leaves the alternate screen and
/// restores cooked terminal mode so `attach_fn` owns the terminal cleanly; once `attach_fn`
/// returns (e.g. after `Ctrl+\` detach), the dashboard re-enters the alternate screen, forces a
/// full redraw, and resyncs live session state and preview output.
pub async fn run_dashboard<F, Fut>(
    paths: &RuntimePaths,
    auto_start: bool,
    mut attach_fn: F,
) -> Result<(), CoreError>
where
    F: FnMut(RuntimePaths, String) -> Fut,
    Fut: Future<Output = ()>,
{
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(CoreError::Io(io::Error::new(
            ErrorKind::Unsupported,
            "wells ui requires an interactive terminal (TTY)",
        )));
    }

    let exe_path = std::env::current_exe().map_err(CoreError::Io)?;
    ensure_running(&exe_path, paths, Some(&paths.socket_path), auto_start).await?;

    let mut controller = DashboardController::connect(paths).await?;
    controller.sync_initial().await?;

    let mut sigterm = signal(SignalKind::terminate()).map_err(CoreError::Io)?;
    let mut sighup = signal(SignalKind::hangup()).map_err(CoreError::Io)?;

    let mut guard = TerminalGuard::enter().map_err(CoreError::Io)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).map_err(CoreError::Io)?;
    terminal.clear().map_err(CoreError::Io)?;

    let mut input_tick = time::interval(INPUT_POLL_INTERVAL);
    input_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut preview_tick = time::interval(PREVIEW_REFRESH_INTERVAL);
    preview_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let mut events_open = true;
    let mut needs_redraw = true;
    let mut should_quit = false;

    while !should_quit {
        if needs_redraw {
            terminal
                .draw(|frame| ui::render(frame, controller.state()))
                .map_err(CoreError::Io)?;
            needs_redraw = false;
        }

        tokio::select! {
            update = controller.next_update(events_open) => {
                match update {
                    Ok(ControllerUpdate::DaemonEvent(_)) | Ok(ControllerUpdate::BackgroundUpdated) => {
                        needs_redraw = true;
                    }
                    Ok(ControllerUpdate::EventsClosed) => {
                        events_open = false;
                        needs_redraw = true;
                    }
                    Err(err) => {
                        events_open = false;
                        controller.state_mut().set_banner(format!("Event stream error: {err}"));
                        needs_redraw = true;
                    }
                }
            }
            _ = input_tick.tick() => {
                while event::poll(Duration::ZERO).map_err(CoreError::Io)? {
                    match event::read().map_err(CoreError::Io)? {
                        Event::Resize(_, _) => {
                            needs_redraw = true;
                        }
                        Event::Key(key) => {
                            let prev_selected = controller.state().selected_id().cloned();
                            let prev_inspector = controller.state().inspector_open();
                            let action = controller.state_mut().handle_key_event(key);
                            needs_redraw = true;

                            if controller.state().selected_id() != prev_selected.as_ref() {
                                let _ = controller.refresh_selected_preview().await;
                                controller.refresh_selected_inspector();
                            } else if controller.state().inspector_open() && !prev_inspector {
                                controller.refresh_selected_inspector();
                            }

                            match action {
                                Action::None => {}
                                Action::Quit => {
                                    should_quit = true;
                                    break;
                                }
                                Action::Attach(session_id) => {
                                    guard.suspend();
                                    attach_fn(paths.clone(), session_id.as_str().to_owned()).await;
                                    guard.resume().map_err(CoreError::Io)?;
                                    terminal.clear().map_err(CoreError::Io)?;
                                    controller.drain_pending_events();
                                    match controller.sync_initial().await {
                                        Ok(()) => {
                                            controller
                                                .state_mut()
                                                .set_banner(format!("Returned from {session_id}"));
                                        }
                                        Err(err) => {
                                            controller
                                                .state_mut()
                                                .set_banner(format!("Resync failed: {err}"));
                                        }
                                    }
                                    needs_redraw = true;
                                    break;
                                }
                                other => match controller.execute_action(other).await {
                                    Ok(true) => {
                                        should_quit = true;
                                        break;
                                    }
                                    Ok(false) => {}
                                    Err(err) => {
                                        controller
                                            .state_mut()
                                            .set_banner(format!("Error: {err}"));
                                    }
                                },
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ = preview_tick.tick() => {
                controller.state_mut().set_now_ms(now_epoch_ms());
                if controller.state().daemon_connected()
                    && controller.state().selected_id().is_some()
                {
                    let _ = controller.refresh_selected_preview().await;
                    if controller.state().inspector_open() {
                        controller.refresh_selected_inspector();
                    }
                    needs_redraw = true;
                } else if !controller.state().needs_you_sessions().is_empty() {
                    needs_redraw = true;
                }
            }
            _ = sigterm.recv() => {
                should_quit = true;
            }
            _ = sighup.recv() => {
                should_quit = true;
            }
        }
    }

    drop(terminal);
    guard.suspend();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn terminal_guard_restores_on_suspend_resume_drop_and_panic() {
        static ENTER_COUNT: AtomicUsize = AtomicUsize::new(0);
        static LEAVE_COUNT: AtomicUsize = AtomicUsize::new(0);

        fn mock_enter() -> io::Result<()> {
            ENTER_COUNT.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn mock_leave() -> io::Result<()> {
            LEAVE_COUNT.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        ENTER_COUNT.store(0, Ordering::SeqCst);
        LEAVE_COUNT.store(0, Ordering::SeqCst);

        // 1. Enter -> suspend (for attach) -> resume -> drop.
        {
            let mut guard = TerminalGuard::enter_with(mock_enter, mock_leave).expect("enter");
            assert!(guard.is_active());
            guard.suspend();
            assert!(!guard.is_active());
            // Idempotent second suspend.
            guard.suspend();
            assert_eq!(LEAVE_COUNT.load(Ordering::SeqCst), 1);

            guard.resume().expect("resume");
            assert!(guard.is_active());
            assert_eq!(ENTER_COUNT.load(Ordering::SeqCst), 2);
        }
        assert_eq!(LEAVE_COUNT.load(Ordering::SeqCst), 2);

        // 2. Panic unwind still restores terminal cleanly via Drop.
        let panicked = std::panic::catch_unwind(|| {
            let _guard = TerminalGuard::enter_with(mock_enter, mock_leave).expect("enter panic");
            panic!("simulated TUI panic");
        });
        assert!(panicked.is_err());
        assert_eq!(ENTER_COUNT.load(Ordering::SeqCst), 3);
        assert_eq!(LEAVE_COUNT.load(Ordering::SeqCst), 3);
    }
}
