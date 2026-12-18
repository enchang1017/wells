use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{
    App, AppContext, Bounds, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, TaskExt, TitlebarOptions, Window, WindowBounds, WindowOptions,
    point, px, size,
};
use gpui_platform::application;
use image::RgbaImage;
use wells_app::WellsAppView;
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    ShutdownHandle,
};
use wells_protocol::{AgentKind, SessionSpawnParams, TeamRole};

const DEFAULT_E2E_OUT_DIR: &str = "/tmp/wells-gui-e2e";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Compare,
    Update,
    E2e { out_dir: PathBuf },
}

fn parse_mode(args: &[String]) -> Result<Mode> {
    match args.first().map(String::as_str) {
        None | Some("compare") => Ok(Mode::Compare),
        Some("update") => Ok(Mode::Update),
        Some("e2e") => {
            let mut out_dir = PathBuf::from(DEFAULT_E2E_OUT_DIR);
            let mut idx = 1;
            while idx < args.len() {
                match args[idx].as_str() {
                    "--out-dir" => {
                        let Some(dir) = args.get(idx + 1) else {
                            bail!("--out-dir requires a directory path");
                        };
                        out_dir = PathBuf::from(dir);
                        idx += 2;
                    }
                    other => bail!("unknown e2e argument: {other}"),
                }
            }
            Ok(Mode::E2e { out_dir })
        }
        Some(other) => bail!("unknown mode `{other}`; expected compare, update, or e2e"),
    }
}

struct TempSandboxDir {
    root: PathBuf,
}

impl TempSandboxDir {
    fn new(prefix: &str) -> Result<Self> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .context("system clock after epoch")?
            .as_nanos() as u64;
        let root = Path::new("/tmp").join(format!("{prefix}-{}-{nonce:x}", std::process::id()));
        std::fs::create_dir_all(root.join("st")).context("create isolated state dir")?;
        std::fs::create_dir_all(root.join("lg")).context("create isolated log dir")?;
        std::fs::create_dir_all(root.join("work")).context("create isolated workspace dir")?;
        Ok(Self { root })
    }

    fn runtime_paths(&self) -> Result<RuntimePaths> {
        let sock = self.root.join("d.sock");
        ensure!(
            sock.as_os_str().as_encoded_bytes().len() < 104,
            "isolated socket path exceeds macOS 104-byte limit: {}",
            sock.display()
        );
        RuntimePaths::resolve_with_env(Some(&sock), 0, |key| match key {
            "WELLS_STATE_DIR" => Some(self.root.join("st").to_string_lossy().into_owned()),
            "WELLS_LOG_DIR" => Some(self.root.join("lg").to_string_lossy().into_owned()),
            _ => None,
        })
        .context("resolve isolated runtime paths")
    }

    fn work_dir(&self) -> PathBuf {
        self.root.join("work")
    }

    fn layout_path(&self) -> PathBuf {
        self.root.join("layout.json")
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Drop for TempSandboxDir {
    fn drop(&mut self) {
        self.cleanup();
    }
}

struct IsolatedE2eDaemon {
    paths: RuntimePaths,
    shutdown_handle: ShutdownHandle,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl IsolatedE2eDaemon {
    fn start(paths: RuntimePaths) -> Result<Self> {
        let bind_paths = paths.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Result<ShutdownHandle, String>>();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime for isolated e2e daemon");
            rt.block_on(async move {
                let notifier: Arc<dyn Notifier> = Arc::new(MockNotifier::new());
                let server = match DaemonServer::bind_with_notifier(
                    bind_paths,
                    NotificationConfig {
                        enabled: false,
                        ..NotificationConfig::default()
                    },
                    notifier,
                )
                .await
                {
                    Ok(server) => server,
                    Err(err) => {
                        let _ = tx.send(Err(err.to_string()));
                        return;
                    }
                };
                let shutdown_handle = server.shutdown_handle();
                let _ = tx.send(Ok(shutdown_handle));
                let _ = server.run().await;
            });
        });
        let shutdown_handle = rx
            .recv_timeout(Duration::from_secs(5))
            .context("timed out waiting for isolated e2e daemon to start")?
            .map_err(|err| anyhow::anyhow!("isolated e2e daemon failed to bind: {err}"))?;
        Ok(Self {
            paths,
            shutdown_handle,
            thread: Some(thread),
        })
    }

    fn seed_live_workspace(&self, work_dir: &Path) -> Result<()> {
        let sock = self.paths.socket_path.clone();
        let cwd = work_dir.to_string_lossy().into_owned();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("tokio runtime for e2e seeding")?;
        rt.block_on(async move {
            let mut client = DaemonClient::connect(&sock)
                .await
                .context("connect to isolated e2e daemon")?;
            let lead = client
                .session_spawn(&SessionSpawnParams {
                    name: Some("Alpha Lead".to_owned()),
                    command: vec![
                        "/bin/sh".to_owned(),
                        "-c".to_owned(),
                        "printf '\\033[36mWELLS E2E LIVE WORKSPACE\\033[0m\\n'; printf 'Team: Alpha Team (Lead)\\n'; while IFS= read -r line; do printf 'ECHO:%s\\n' \"$line\"; done"
                            .to_owned(),
                    ],
                    cwd: Some(cwd.clone()),
                    cols: Some(100),
                    rows: Some(30),
                    env: BTreeMap::new(),
                    agent_kind: Some(AgentKind::Claude),
                    team_id: Some("alpha-team".to_owned()),
                    team_name: Some("Alpha Team".to_owned()),
                    role: Some(TeamRole::Lead),
                    parent_session_id: None,
                    agent_session_hash: None,
                    worktree_path: None,
                    task_summary: Some("Coordinate interactive Metal E2E checks".to_owned()),
                    labels: BTreeMap::new(),
                })
                .await
                .context("spawn e2e lead session")?;
            let _worker = client
                .session_spawn(&SessionSpawnParams {
                    name: Some("Alpha Worker".to_owned()),
                    command: vec![
                        "/bin/sh".to_owned(),
                        "-c".to_owned(),
                        "printf '\\033[33mWELLS E2E LIVE WORKSPACE\\033[0m\\n'; printf 'Team: Alpha Team (Worker)\\n'; sleep 120".to_owned(),
                    ],
                    cwd: Some(cwd),
                    cols: Some(100),
                    rows: Some(30),
                    env: BTreeMap::new(),
                    agent_kind: Some(AgentKind::Codex),
                    team_id: Some("alpha-team".to_owned()),
                    team_name: Some("Alpha Team".to_owned()),
                    role: Some(TeamRole::Worker),
                    parent_session_id: Some(lead.session.id),
                    agent_session_hash: None,
                    worktree_path: None,
                    task_summary: Some("Verify splits, overlays, and responsive bounds".to_owned()),
                    labels: BTreeMap::new(),
                })
                .await
                .context("spawn e2e worker session")?;
            Ok(())
        })
    }

    fn shutdown(&mut self) {
        let sock = self.paths.socket_path.clone();
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(async move {
                if let Ok(mut client) = DaemonClient::connect(&sock).await {
                    let _ = client.shutdown(true).await;
                }
            });
        }
        self.shutdown_handle.trigger();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IsolatedE2eDaemon {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.shutdown();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameStats {
    width: u32,
    height: u32,
    sampled_unique_colors: usize,
    luma_span: u8,
}

/// Validates that a rendered Metal frame is non-empty and visually non-uniform (not blank/crashed).
fn validate_rendered_frame(img: &RgbaImage) -> Result<FrameStats> {
    let (width, height) = img.dimensions();
    ensure!(
        width >= 320 && height >= 200,
        "rendered frame dimensions too small: {width}x{height}"
    );
    let step_x = (width / 64).max(1);
    let step_y = (height / 64).max(1);
    let mut colors = HashSet::new();
    let mut min_luma = u8::MAX;
    let mut max_luma = 0u8;
    let mut non_zero_alpha = 0usize;

    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            let px = img.get_pixel(x, y);
            if px[3] > 0 {
                non_zero_alpha += 1;
            }
            // Quantize slightly so subtle antialiasing doesn't inflate uniform frames.
            colors.insert((px[0] >> 2, px[1] >> 2, px[2] >> 2));
            let luma = ((u16::from(px[0]) * 77 + u16::from(px[1]) * 150 + u16::from(px[2]) * 29)
                >> 8) as u8;
            min_luma = min_luma.min(luma);
            max_luma = max_luma.max(luma);
            x += step_x;
        }
        y += step_y;
    }

    let luma_span = max_luma.saturating_sub(min_luma);
    ensure!(
        non_zero_alpha > 0,
        "rendered frame is completely transparent"
    );
    ensure!(
        colors.len() >= 4 && luma_span >= 16,
        "rendered frame appears blank/uniform (unique_colors={}, luma_span={luma_span})",
        colors.len()
    );
    Ok(FrameStats {
        width,
        height,
        sampled_unique_colors: colors.len(),
        luma_span,
    })
}

fn dispatch_click(
    window: &mut Window,
    view: &gpui::Entity<WellsAppView>,
    selector: &str,
    cx: &mut App,
) -> Result<()> {
    let bounds = view
        .read(cx)
        .hit_target_bounds(selector)
        .with_context(|| format!("missing laid-out hit target `{selector}`"))?;
    ensure!(
        bounds.size.width.as_f32() > 0.0 && bounds.size.height.as_f32() > 0.0,
        "hit target `{selector}` has zero size: {bounds:?}"
    );
    let pos = bounds.center();
    let _ = window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position: pos,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    let _ = window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position: pos,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 1,
        }),
        cx,
    );
    Ok(())
}

fn dispatch_key(window: &mut Window, keystroke: &'static str, cx: &mut App) -> Result<()> {
    let keystroke = Keystroke::parse(keystroke)
        .map_err(|err| anyhow::anyhow!("invalid keystroke `{keystroke}`: {err}"))?;
    let _ = window.dispatch_event(
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        }),
        cx,
    );
    Ok(())
}

fn capture_step(
    window: &mut Window,
    cx: &mut App,
    out_dir: &Path,
    filename: &str,
    description: &str,
) -> Result<()> {
    window.draw(cx).clear(cx);
    let img = window
        .render_to_image()
        .with_context(|| format!("render_to_image failed at step `{filename}`"))?;
    let stats = validate_rendered_frame(&img)
        .with_context(|| format!("frame validation failed at step `{filename}`"))?;
    let path = out_dir.join(filename);
    img.save(&path)
        .with_context(|| format!("save screenshot {}", path.display()))?;
    println!(
        "[e2e] {filename}: {description} ({}x{}, colors={}, luma_span={}) -> {}",
        stats.width,
        stats.height,
        stats.sampled_unique_colors,
        stats.luma_span,
        path.display()
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match parse_mode(&args) {
        Ok(mode) => mode,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("usage: wells-gui-visual [compare|update|e2e [--out-dir <DIR>]]");
            std::process::exit(2);
        }
    };

    match mode {
        Mode::Compare => run_static_visual("compare"),
        Mode::Update => run_static_visual("update"),
        Mode::E2e { out_dir } => run_interactive_e2e(out_dir),
    }
}

fn run_static_visual(mode: &'static str) {
    let sandbox = TempSandboxDir::new("w-gui").expect("create isolated visual sandbox");
    let paths = sandbox.runtime_paths().expect("short isolated socket path");
    let root = sandbox.root().to_path_buf();

    let failed = Arc::new(AtomicBool::new(false));
    let failed_after_run = failed.clone();
    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        let task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("wells visual fixture".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(14.0))),
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| WellsAppView::new_for_midnight_snapshot(paths, window, cx))
            },
        );
        let failed = failed.clone();
        cx.spawn(async move |cx| {
            let result = async {
                let window = task.await?;
                let screenshot = cx.update_window(window.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.render_to_image()
                })??;
                compare_or_update(&screenshot, mode)
            }
            .await;
            let _ = std::fs::remove_dir_all(&root);
            if let Err(error) = &result {
                eprintln!("native GUI visual check failed: {error:#}");
                failed.store(true, Ordering::Relaxed);
                std::process::exit(1);
            }
            cx.update(|cx| cx.quit());
            result
        })
        .detach_and_log_err(cx);
    });
    drop(sandbox);
    if failed_after_run.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}

fn run_interactive_e2e(out_dir: PathBuf) {
    if let Err(err) = std::fs::create_dir_all(&out_dir) {
        eprintln!(
            "failed to create e2e output directory {}: {err}",
            out_dir.display()
        );
        std::process::exit(1);
    }

    let sandbox = TempSandboxDir::new("w-e2e").expect("create isolated e2e sandbox");
    let paths = sandbox
        .runtime_paths()
        .expect("resolve isolated e2e runtime paths");
    let layout_path = sandbox.layout_path();
    let sandbox_root = sandbox.root().to_path_buf();
    let sandbox_root_for_app = sandbox_root.clone();

    let daemon = IsolatedE2eDaemon::start(paths.clone()).expect("start isolated e2e daemon");
    daemon
        .seed_live_workspace(&sandbox.work_dir())
        .expect("seed isolated e2e workspace");
    let daemon = Arc::new(std::sync::Mutex::new(Some(daemon)));
    let daemon_for_app = daemon.clone();

    let failed = Arc::new(AtomicBool::new(false));
    let failed_after_run = failed.clone();

    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        let task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("wells interactive e2e".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(14.0))),
                }),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| WellsAppView::new(paths, Some(layout_path), window, cx)),
        );

        let failed = failed.clone();
        let out_dir = out_dir.clone();
        cx.spawn(async move |cx| {
            let result: Result<()> = async {
                let window_handle = task.await?;
                let any_window = window_handle.into();

                // Wait until the live view connects to our isolated daemon and renders live output.
                let deadline = Instant::now() + Duration::from_secs(8);
                loop {
                    let (ready, diag) = cx.update_window(any_window, |root, window, cx| {
                        let view = root
                            .downcast::<WellsAppView>()
                            .expect("root view is WellsAppView");
                        let (ready, diag) = view.update(cx, |v, cx| {
                            if v.poll_backend_now() {
                                cx.notify();
                            }
                            let connected = v.is_daemon_connected();
                            let count = v.session_count();
                            let has_text = v.has_rendered_text("WELLS E2E LIVE WORKSPACE");
                            (
                                connected && count >= 2 && has_text,
                                format!("connected={connected}, sessions={count}, has_text={has_text}"),
                            )
                        });
                        window.draw(cx).clear(cx);
                        (ready, diag)
                    })?;
                    if ready {
                        break;
                    }
                    ensure!(
                        Instant::now() < deadline,
                        "timed out waiting for native window to connect and render live daemon output ({diag})"
                    );
                    cx.background_executor()
                        .timer(Duration::from_millis(30))
                        .await;
                }

                // Step 1: Live workspace with team sidebar & active terminal.
                cx.update_window(any_window, |_, window, cx| {
                    capture_step(
                        window,
                        cx,
                        &out_dir,
                        "01-workspace-live.png",
                        "Live workspace with team sidebar & active terminal",
                    )
                })??;

                // Step 2: Cmd+D split + Cmd+T new tab + Cmd+1 back to split tab.
                cx.update_window(any_window, |root, window, cx| -> Result<()> {
                    let view = root
                        .downcast::<WellsAppView>()
                        .expect("root view is WellsAppView");
                    dispatch_key(window, "cmd-d", cx)?;
                    window.draw(cx).clear(cx);
                    dispatch_key(window, "cmd-t", cx)?;
                    window.draw(cx).clear(cx);
                    dispatch_key(window, "cmd-1", cx)?;
                    window.draw(cx).clear(cx);
                    let (tabs, panes, ..) = view.read(cx).e2e_snapshot();
                    ensure!(
                        tabs == 2 && panes == 2,
                        "expected 2 tabs and 2 panes after Cmd+D, Cmd+T, Cmd+1; got tabs={tabs}, panes={panes}"
                    );
                    capture_step(
                        window,
                        cx,
                        &out_dir,
                        "02-split-and-tabs.png",
                        "Split right (Cmd+D) + New tab (Cmd+T) + Switch tab (Cmd+1)",
                    )
                })??;

                // Step 3: Click Search icon -> Quick Go-To palette -> capture -> Esc.
                cx.update_window(any_window, |root, window, cx| -> Result<()> {
                    let view = root
                        .downcast::<WellsAppView>()
                        .expect("root view is WellsAppView");
                    window.draw(cx).clear(cx);
                    let target = view.read(cx).hit_target_bounds("workspace-search");
                    ensure!(target.is_some(), "workspace-search hit target missing");
                    dispatch_click(window, &view, "workspace-search", cx)?;
                    window.draw(cx).clear(cx);
                    let (_, _, palette_open, ..) = view.read(cx).e2e_snapshot();
                    ensure!(palette_open, "clicking workspace-search did not open palette");
                    capture_step(
                        window,
                        cx,
                        &out_dir,
                        "03-quick-nav-palette.png",
                        "Quick Go-To palette via Search icon click",
                    )?;
                    dispatch_key(window, "escape", cx)?;
                    window.draw(cx).clear(cx);
                    ensure!(
                        !view.read(cx).e2e_snapshot().2,
                        "Escape did not close Quick Go-To palette"
                    );
                    Ok(())
                })??;

                // Step 4: Click Settings gear -> toggle Compact controls -> capture -> toggle back -> Esc.
                cx.update_window(any_window, |root, window, cx| -> Result<()> {
                    let view = root
                        .downcast::<WellsAppView>()
                        .expect("root view is WellsAppView");
                    window.draw(cx).clear(cx);
                    dispatch_click(window, &view, "workspace-settings", cx)?;
                    window.draw(cx).clear(cx);
                    ensure!(
                        view.read(cx).e2e_snapshot().3,
                        "clicking workspace-settings did not open settings modal"
                    );
                    dispatch_click(window, &view, "settings-compact", cx)?;
                    window.draw(cx).clear(cx);
                    capture_step(
                        window,
                        cx,
                        &out_dir,
                        "04-settings-panel.png",
                        "Settings modal via gear click + live preference toggle",
                    )?;
                    // Restore compact off and close settings with Escape.
                    dispatch_click(window, &view, "settings-compact", cx)?;
                    window.draw(cx).clear(cx);
                    dispatch_key(window, "escape", cx)?;
                    window.draw(cx).clear(cx);
                    ensure!(
                        !view.read(cx).e2e_snapshot().3,
                        "Escape did not close Settings modal"
                    );
                    Ok(())
                })??;

                // Step 5: Click Inspector header button -> verify Inspector -> click Agents button -> capture -> close both.
                cx.update_window(any_window, |root, window, cx| -> Result<()> {
                    let view = root
                        .downcast::<WellsAppView>()
                        .expect("root view is WellsAppView");
                    window.draw(cx).clear(cx);
                    dispatch_click(window, &view, "terminal-inspector", cx)?;
                    window.draw(cx).clear(cx);
                    ensure!(
                        view.read(cx).e2e_snapshot().4,
                        "clicking terminal-inspector did not open Inspector panel"
                    );
                    dispatch_click(window, &view, "workspace-agents-open", cx)?;
                    window.draw(cx).clear(cx);
                    ensure!(
                        view.read(cx).e2e_snapshot().5,
                        "clicking workspace-agents-open did not open Agents panel"
                    );
                    capture_step(
                        window,
                        cx,
                        &out_dir,
                        "05-inspector-and-agents.png",
                        "Inspector panel + Agents overlay",
                    )?;
                    dispatch_key(window, "escape", cx)?;
                    window.draw(cx).clear(cx);
                    dispatch_click(window, &view, "inspector-close-btn", cx)?;
                    window.draw(cx).clear(cx);
                    let (_, _, _, _, inspector_open, agents_open, _) = view.read(cx).e2e_snapshot();
                    ensure!(
                        !inspector_open && !agents_open,
                        "Inspector and Agents panel should both be closed"
                    );
                    Ok(())
                })??;

                // Step 6: Click History button -> capture -> Esc.
                cx.update_window(any_window, |root, window, cx| -> Result<()> {
                    let view = root
                        .downcast::<WellsAppView>()
                        .expect("root view is WellsAppView");
                    window.draw(cx).clear(cx);
                    dispatch_click(window, &view, "workspace-history", cx)?;
                    window.draw(cx).clear(cx);
                    ensure!(
                        view.read(cx).e2e_snapshot().6,
                        "clicking workspace-history did not open History drawer"
                    );
                    capture_step(
                        window,
                        cx,
                        &out_dir,
                        "06-history-drawer.png",
                        "History & Team Revive drawer",
                    )?;
                    dispatch_key(window, "escape", cx)?;
                    window.draw(cx).clear(cx);
                    ensure!(
                        !view.read(cx).e2e_snapshot().6,
                        "Escape did not close History drawer"
                    );
                    Ok(())
                })??;

                // Step 7: Resize to narrow responsive layout (720x520) -> draw -> capture.
                cx.update_window(any_window, |_, window, cx| -> Result<()> {
                    window.resize(size(px(720.0), px(520.0)));
                    window.draw(cx).clear(cx);
                    Ok(())
                })??;
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                cx.update_window(any_window, |_, window, cx| {
                    capture_step(
                        window,
                        cx,
                        &out_dir,
                        "07-narrow-responsive.png",
                        "Narrow responsive viewport (720x520)",
                    )
                })??;

                Ok(())
            }
            .await;

            // Stop isolated daemon before quitting the AppKit event loop.
            if let Some(mut d) = daemon_for_app.lock().expect("daemon lock").take() {
                d.shutdown();
            }
            let _ = std::fs::remove_dir_all(&sandbox_root_for_app);

            if let Err(error) = &result {
                eprintln!("native GUI interactive E2E failed: {error:#}");
                failed.store(true, Ordering::Relaxed);
                std::process::exit(1);
            }
            if sandbox_root_for_app.exists() {
                eprintln!(
                    "native GUI interactive E2E left temp sandbox behind: {}",
                    sandbox_root_for_app.display()
                );
                std::process::exit(1);
            }
            println!("[e2e] ALL 7 native Metal interactive steps passed with zero sandbox leaks.");
            cx.update(|cx| cx.quit());
            result
        })
        .detach_and_log_err(cx);
    });

    if let Some(mut d) = daemon.lock().expect("daemon lock").take() {
        d.shutdown();
    }
    drop(sandbox);

    if sandbox_root.exists() {
        eprintln!(
            "native GUI interactive E2E left temp sandbox behind: {}",
            sandbox_root.display()
        );
        std::process::exit(1);
    }
    if failed_after_run.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
    println!("[e2e] ALL 7 native Metal interactive steps passed with zero sandbox leaks.");
}

fn compare_or_update(screenshot: &RgbaImage, mode: &str) -> Result<()> {
    let baseline_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gui-baselines/workspace-empty.png");
    if mode == "update" {
        std::fs::create_dir_all(baseline_path.parent().unwrap())?;
        screenshot.save(&baseline_path)?;
        println!("updated native baseline: {}", baseline_path.display());
        return Ok(());
    }

    let baseline = image::open(&baseline_path)?.to_rgba8();
    ensure!(
        baseline.dimensions() == screenshot.dimensions(),
        "visual baseline dimensions changed"
    );
    let mut diff = screenshot.clone();
    let mut changed = 0usize;
    for ((actual, expected), output) in screenshot
        .pixels()
        .zip(baseline.pixels())
        .zip(diff.pixels_mut())
    {
        let delta = [
            actual[0].abs_diff(expected[0]),
            actual[1].abs_diff(expected[1]),
            actual[2].abs_diff(expected[2]),
        ];
        if delta.iter().any(|channel| *channel > 12) {
            changed += 1;
            *output = image::Rgba([255, 0, 255, 255]);
        } else {
            *output = image::Rgba([0, 0, 0, 255]);
        }
    }
    let total = (screenshot.width() as usize) * (screenshot.height() as usize);
    if changed > total / 200 {
        let diff_path = std::env::temp_dir().join("wells-f26-visual-diff.png");
        diff.save(&diff_path)?;
        bail!(
            "native UI differs at {changed}/{total} pixels; diff: {}",
            diff_path.display()
        );
    }
    println!("native visual regression passed ({changed}/{total} pixels over tolerance)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn parse_mode_handles_compare_update_and_e2e_flags() {
        assert_eq!(parse_mode(&[]).unwrap(), Mode::Compare);
        assert_eq!(parse_mode(&["compare".into()]).unwrap(), Mode::Compare);
        assert_eq!(parse_mode(&["update".into()]).unwrap(), Mode::Update);
        assert_eq!(
            parse_mode(&["e2e".into()]).unwrap(),
            Mode::E2e {
                out_dir: PathBuf::from(DEFAULT_E2E_OUT_DIR)
            }
        );
        assert_eq!(
            parse_mode(&["e2e".into(), "--out-dir".into(), "/tmp/custom-e2e".into()]).unwrap(),
            Mode::E2e {
                out_dir: PathBuf::from("/tmp/custom-e2e")
            }
        );
        assert!(parse_mode(&["e2e".into(), "--out-dir".into()]).is_err());
        assert!(parse_mode(&["bogus".into()]).is_err());
    }

    #[test]
    fn validate_rendered_frame_rejects_blank_and_tiny_frames() {
        let tiny = RgbaImage::from_pixel(64, 64, Rgba([20, 30, 40, 255]));
        assert!(validate_rendered_frame(&tiny).is_err());

        let black = RgbaImage::from_pixel(800, 600, Rgba([0, 0, 0, 255]));
        assert!(validate_rendered_frame(&black).is_err());

        let solid = RgbaImage::from_pixel(800, 600, Rgba([13, 17, 23, 255]));
        assert!(validate_rendered_frame(&solid).is_err());

        let transparent = RgbaImage::from_pixel(800, 600, Rgba([0, 0, 0, 0]));
        assert!(validate_rendered_frame(&transparent).is_err());
    }

    #[test]
    fn validate_rendered_frame_accepts_realistic_ui_frame() {
        let mut img = RgbaImage::from_pixel(800, 600, Rgba([13, 17, 23, 255]));
        // Draw sidebar, header, accent pill, and light text pixels.
        for y in 0..600 {
            for x in 0..220 {
                img.put_pixel(x, y, Rgba([12, 21, 32, 255]));
            }
        }
        for y in 0..44 {
            for x in 0..800 {
                img.put_pixel(x, y, Rgba([16, 27, 41, 255]));
            }
        }
        for y in 60..140 {
            for x in 260..540 {
                img.put_pixel(x, y, Rgba([102, 214, 255, 255]));
            }
        }
        for y in 200..260 {
            for x in 300..600 {
                img.put_pixel(x, y, Rgba([230, 237, 243, 255]));
            }
        }
        let stats = validate_rendered_frame(&img).expect("realistic UI frame passes validation");
        assert_eq!((stats.width, stats.height), (800, 600));
        assert!(stats.sampled_unique_colors >= 4);
        assert!(stats.luma_span >= 16);
    }
}
