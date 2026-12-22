//! Native Metal capture of the Git view (F67): opens the view on seeded sandbox repositories in a
//! real AppKit window and saves PNGs of each state for visual review.

mod seed;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, Modifiers, MouseButton,
    MouseDownEvent, PlatformInput, TaskExt, TitlebarOptions, Window, WindowBounds, WindowOptions,
    point, px, size,
};
use gpui_platform::application;
use wells_app::WellsAppView;
use wells_core::RuntimePaths;

const DEFAULT_OUT_DIR: &str = "/tmp/wells-git-visual";

fn parse_out_dir(args: &[String]) -> Result<PathBuf> {
    match args {
        [] => Ok(PathBuf::from(DEFAULT_OUT_DIR)),
        [flag, dir] if flag == "--out-dir" => Ok(PathBuf::from(dir)),
        other => bail!("usage: wells-git-visual [--out-dir <DIR>] (got {other:?})"),
    }
}

fn sandbox_root() -> Result<PathBuf> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .subsec_nanos();
    let root = Path::new("/tmp").join(format!("w-gv-{}-{nonce:x}", std::process::id()));
    std::fs::create_dir_all(root.join("st"))?;
    std::fs::create_dir_all(root.join("lg"))?;
    Ok(root)
}

fn runtime_paths(root: &Path) -> Result<RuntimePaths> {
    let sock = root.join("d.sock");
    ensure!(sock.as_os_str().len() < 104, "socket path too long");
    RuntimePaths::resolve_with_env(Some(&sock), 0, |key| match key {
        "WELLS_STATE_DIR" => Some(root.join("st").display().to_string()),
        "WELLS_LOG_DIR" => Some(root.join("lg").display().to_string()),
        _ => None,
    })
    .context("resolve isolated runtime paths")
}

fn view_of(root: gpui::AnyView) -> Entity<WellsAppView> {
    root.downcast::<WellsAppView>()
        .expect("root view is WellsAppView")
}

async fn settle(cx: &mut AsyncApp, window: AnyWindowHandle, millis: u64) -> Result<()> {
    let until = Instant::now() + Duration::from_millis(millis);
    while Instant::now() < until {
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))?;
        cx.background_executor()
            .timer(Duration::from_millis(30))
            .await;
    }
    Ok(())
}

async fn wait_ready(cx: &mut AsyncApp, window: AnyWindowHandle, what: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let ready = cx.update_window(window, |root, window, cx| {
            window.draw(cx).clear(cx);
            view_of(root).read(cx).git_visual_ready()
        })?;
        if ready {
            return settle(cx, window, 250).await;
        }
        ensure!(Instant::now() < deadline, "timed out waiting for {what}");
        cx.background_executor()
            .timer(Duration::from_millis(40))
            .await;
    }
}

fn capture(window: &mut Window, cx: &mut App, out: &Path, name: &str, what: &str) -> Result<()> {
    window.draw(cx).clear(cx);
    let image = window
        .render_to_image()
        .with_context(|| format!("render {name}"))?;
    let path = out.join(name);
    image.save(&path)?;
    println!(
        "[git-visual] {name}: {what} ({}x{}) -> {}",
        image.width(),
        image.height(),
        path.display()
    );
    Ok(())
}

fn right_click(
    window: &mut Window,
    view: &Entity<WellsAppView>,
    selector: &str,
    cx: &mut App,
) -> Result<()> {
    let bounds = view
        .read(cx)
        .hit_target_bounds(selector)
        .with_context(|| format!("missing hit target {selector}"))?;
    let position = point(bounds.origin.x + px(260.0), bounds.center().y);
    let _ = window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button: MouseButton::Right,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    Ok(())
}

struct Run {
    window: AnyWindowHandle,
    out: PathBuf,
}

impl Run {
    async fn shot(&self, cx: &mut AsyncApp, name: &str, what: &str) -> Result<()> {
        wait_ready(cx, self.window, name).await?;
        let out = self.out.clone();
        cx.update_window(self.window, |_, window, cx| {
            capture(window, cx, &out, name, what)
        })?
    }

    fn with_view<R>(
        &self,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut WellsAppView, &mut gpui::Context<WellsAppView>) -> R,
    ) -> Result<R> {
        cx.update_window(self.window, |root, _, cx| view_of(root).update(cx, f))
    }
}

async fn graph_steps(run: &Run, cx: &mut AsyncApp) -> Result<()> {
    run.shot(
        cx,
        "01-graph-overview.png",
        "graph overview with WIP row, pills and lanes",
    )
    .await?;
    let found = run.with_view(cx, |v, cx| {
        v.git_visual_select_subject("Merge branch 'feature/login'", cx)
    })?;
    ensure!(found, "merge commit is in the graph");
    run.shot(
        cx,
        "02-commit-selected.png",
        "selected merge commit with details",
    )
    .await?;
    run.with_view(cx, |v, cx| v.git_visual_select_row(0, cx))?;
    run.shot(cx, "03-wip-staging.png", "WIP row with the staging area")
        .await?;
    run.with_view(cx, |v, cx| {
        v.git_visual_open_diff("src/app.rs", false, false, cx)
    })?;
    run.shot(cx, "04-diff-unified.png", "unified diff with hunk staging")
        .await?;
    run.with_view(cx, |v, cx| {
        v.git_visual_open_diff("src/app.rs", false, true, cx)
    })?;
    run.shot(cx, "05-diff-split.png", "side-by-side diff")
        .await?;
    Ok(())
}

async fn menu_steps(run: &Run, cx: &mut AsyncApp) -> Result<()> {
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_select_subject("Color every lane", cx)
    })?;
    wait_ready(cx, run.window, "commit").await?;
    let row = run.with_view(cx, |v, _| v.git_visual_selected_row())?;
    let selector = format!("git-row-{}", row.context("a selected row")?);
    cx.update_window(run.window, |root, window, cx| {
        right_click(window, &view_of(root), &selector, cx)
    })??;
    run.shot(cx, "06-context-menu.png", "commit context menu")
        .await?;
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_search("lane", cx);
    })?;
    run.shot(cx, "07-search.png", "search highlights with next/prev")
        .await?;
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_select_subject("Merge branch 'feature/login'", cx);
        v.git_visual_open_commit_diff(true, cx)
    })?;
    wait_ready(cx, run.window, "commit detail").await?;
    run.with_view(cx, |v, cx| v.git_visual_open_commit_diff(true, cx))?;
    run.shot(
        cx,
        "08-commit-diff-split.png",
        "commit file diff side by side",
    )
    .await?;
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_select_subject("Add module 2", cx);
        v.git_visual_hard_reset_dialog(true);
    })?;
    run.shot(cx, "10-hard-reset-confirm.png", "hard reset second confirm")
        .await?;
    run.with_view(cx, |v, _| v.git_visual_close_overlays())
}

async fn conflict_steps(run: &Run, cx: &mut AsyncApp, conflict: &Path) -> Result<()> {
    let dir = conflict.display().to_string();
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_set_folder(&dir, cx);
    })?;
    wait_ready(cx, run.window, "conflict repo").await?;
    let stopped = run.with_view(cx, |v, cx| {
        v.git_visual_select_row(0, cx);
        v.git_visual_in_progress()
    })?;
    ensure!(stopped, "the conflict repository shows a merge in progress");
    run.shot(
        cx,
        "09-conflict-banner.png",
        "merge conflict banner and resolution actions",
    )
    .await
}

async fn changes_steps(run: &Run, cx: &mut AsyncApp) -> Result<()> {
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_set_mode(true);
        v.git_visual_open_diff("src/app.rs", false, false, cx);
    })?;
    run.shot(
        cx,
        "11-changes-mode.png",
        "Changes mode with file lists, diff and commit box",
    )
    .await?;
    run.with_view(cx, |v, _| {
        v.git_visual_close_overlays();
        v.git_visual_set_mode(false);
    })
}

async fn pinned_steps(run: &Run, cx: &mut AsyncApp) -> Result<()> {
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_pin(cx);
    })?;
    wait_ready(cx, run.window, "pinned tab").await?;
    run.shot(
        cx,
        "13-pinned-tab.png",
        "Git pinned as a tab next to the terminal tabs",
    )
    .await
}

async fn not_repo_steps(run: &Run, cx: &mut AsyncApp, plain: &Path, repo: &Path) -> Result<()> {
    let (plain, repo) = (plain.display().to_string(), repo.display().to_string());
    run.with_view(cx, |v, cx| {
        v.git_visual_close_overlays();
        v.git_visual_add_space("Demo repo", &repo);
        v.git_visual_set_folder(&plain, cx);
    })?;
    wait_ready(cx, run.window, "plain folder").await?;
    let empty = run.with_view(cx, |v, _| v.git_visual_not_repo())?;
    ensure!(empty, "the plain folder shows the not-a-repo state");
    run.shot(
        cx,
        "12-not-a-repo.png",
        "not-a-repo empty state with the folder and a Space repo",
    )
    .await
}

fn open_window(
    cx: &mut App,
    paths: RuntimePaths,
) -> gpui::Task<Result<gpui::WindowHandle<WellsAppView>>> {
    let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("wells git view capture".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.0), px(14.0))),
            }),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| WellsAppView::new_for_git_visual(paths, window, cx)),
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = parse_out_dir(&args).unwrap_or_else(|err| {
        eprintln!("{err:#}");
        std::process::exit(2);
    });
    let root = sandbox_root().expect("sandbox");
    let paths = runtime_paths(&root).expect("paths");
    let seeded = seed::seed(&root).expect("seed repositories");
    let plain = root.join("plain");
    std::fs::create_dir_all(&plain).expect("plain folder");
    std::fs::create_dir_all(&out).expect("output directory");
    let cleanup = root.clone();
    application().run(move |cx: &mut App| {
        let task = open_window(cx, paths);
        cx.spawn(async move |cx| {
            let result: Result<()> = async {
                let window = task.await?.into();
                let run = Run { window, out };
                let repo = seeded.repo.display().to_string();
                let env = seeded.env.clone();
                run.with_view(cx, |v, cx| {
                    v.git_visual_open(&repo, env, "/usr/bin:/bin", cx)
                })?;
                graph_steps(&run, cx).await?;
                changes_steps(&run, cx).await?;
                pinned_steps(&run, cx).await?;
                menu_steps(&run, cx).await?;
                conflict_steps(&run, cx, &seeded.conflict).await?;
                not_repo_steps(&run, cx, &plain, &seeded.repo).await
            }
            .await;
            let _ = std::fs::remove_dir_all(&cleanup);
            if let Err(err) = &result {
                eprintln!("git view capture failed: {err:#}");
                std::process::exit(1);
            }
            cx.update(|cx| cx.quit());
            result
        })
        .detach_and_log_err(cx);
    });
    let _ = std::fs::remove_dir_all(&root);
}
