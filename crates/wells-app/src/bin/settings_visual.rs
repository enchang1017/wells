//! Native Metal capture of every Settings section at 1440x900, plus one at 1080x720.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, TaskExt, TitlebarOptions, Window,
    WindowBounds, WindowOptions, point, px, size,
};
use gpui_platform::application;
use wells_app::WellsAppView;
use wells_core::RuntimePaths;

const DEFAULT_OUT_DIR: &str = "/tmp/wells-settings-visual";

fn parse_out_dir(args: &[String]) -> Result<PathBuf> {
    match args {
        [] => Ok(PathBuf::from(DEFAULT_OUT_DIR)),
        [flag, dir] if flag == "--out-dir" => Ok(PathBuf::from(dir)),
        other => bail!("usage: wells-settings-visual [--out-dir <DIR>] (got {other:?})"),
    }
}

fn sandbox_root() -> Result<PathBuf> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .subsec_nanos();
    let root = Path::new("/tmp").join(format!("w-sv-{}-{nonce:x}", std::process::id()));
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

fn capture(window: &mut Window, cx: &mut App, out: &Path, name: &str) -> Result<()> {
    window.draw(cx).clear(cx);
    let image = window
        .render_to_image()
        .with_context(|| format!("render {name}"))?;
    let path = out.join(name);
    image.save(&path)?;
    println!(
        "[settings-visual] {name} ({}x{}) -> {}",
        image.width(),
        image.height(),
        path.display()
    );
    Ok(())
}

struct Run {
    window: AnyWindowHandle,
    out: PathBuf,
}

impl Run {
    async fn shot(&self, cx: &mut AsyncApp, name: &str) -> Result<()> {
        settle(cx, self.window, 400).await?;
        let out = self.out.clone();
        cx.update_window(self.window, |_, window, cx| capture(window, cx, &out, name))?
    }

    fn show(&self, cx: &mut AsyncApp, section: &str) -> Result<()> {
        cx.update_window(self.window, |root, _, cx| {
            view_of(root).update(cx, |v, cx| v.settings_visual_show(section, cx))
        })
    }

    fn scroll(&self, cx: &mut AsyncApp, y: f32) -> Result<()> {
        cx.update_window(self.window, |root, _, cx| {
            view_of(root).update(cx, |v, cx| v.settings_visual_scroll(y, cx))
        })
    }

    fn resize(&self, cx: &mut AsyncApp, width: f32, height: f32) -> Result<()> {
        cx.update_window(self.window, |_, window, _| {
            window.resize(size(px(width), px(height)));
        })
    }
}

async fn usage_steps(run: &Run, cx: &mut AsyncApp) -> Result<()> {
    for (collapsed, name) in [
        (false, "00-sidebar-usage.png"),
        (true, "00b-sidebar-usage-collapsed.png"),
    ] {
        cx.update_window(run.window, |root, _, cx| {
            view_of(root).update(cx, |v, cx| v.quota_visual_seed(collapsed, cx))
        })?;
        run.shot(cx, name).await?;
    }
    Ok(())
}

async fn steps(run: &Run, cx: &mut AsyncApp) -> Result<()> {
    usage_steps(run, cx).await?;
    for (index, section) in WellsAppView::settings_visual_sections()
        .into_iter()
        .enumerate()
    {
        run.show(cx, section)?;
        run.shot(cx, &format!("{:02}-{section}.png", index + 1))
            .await?;
    }
    run.show(cx, "appearance")?;
    run.scroll(cx, 420.0)?;
    run.shot(cx, "02b-appearance-text.png").await?;
    run.scroll(cx, 2000.0)?;
    run.shot(cx, "02c-appearance-alerts.png").await?;
    run.show(cx, "layouts")?;
    run.scroll(cx, 2000.0)?;
    run.shot(cx, "04b-layouts-details.png").await?;
    run.show(cx, "usage")?;
    run.scroll(cx, 2000.0)?;
    run.shot(cx, "08b-usage-checks.png").await?;
    run.resize(cx, 1080.0, 720.0)?;
    run.show(cx, "appearance")?;
    run.shot(cx, "09-appearance-1080x720.png").await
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
                title: Some("wells settings capture".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.0), px(14.0))),
            }),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| WellsAppView::new_for_radar_visual(paths, window, cx)),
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
    std::fs::create_dir_all(&out).expect("output directory");
    let cleanup = root.clone();
    application().run(move |cx: &mut App| {
        let task = open_window(cx, paths);
        cx.spawn(async move |cx| {
            let result: Result<()> = async {
                let window = task.await?.into();
                let run = Run { window, out };
                steps(&run, cx).await
            }
            .await;
            let _ = std::fs::remove_dir_all(&cleanup);
            if let Err(err) = &result {
                eprintln!("settings capture failed: {err:#}");
                std::process::exit(1);
            }
            cx.update(|cx| cx.quit());
            result
        })
        .detach_and_log_err(cx);
    });
    let _ = std::fs::remove_dir_all(&root);
}
