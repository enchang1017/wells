use gpui::{
    App, AppContext, Bounds, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, point, px, size,
};
use gpui_platform::application;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use wells_app::WellsAppView;
use wells_core::RuntimePaths;

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "compare".into());
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    let root = Path::new("/tmp").join(format!("w-gui-{}-{nonce:x}", std::process::id()));
    std::fs::create_dir_all(root.join("st")).expect("create isolated state dir");
    std::fs::create_dir_all(root.join("lg")).expect("create isolated log dir");
    let paths = RuntimePaths::resolve_with_env(Some(&root.join("d.sock")), 0, |key| match key {
        "WELLS_STATE_DIR" => Some(root.join("st").to_string_lossy().into_owned()),
        "WELLS_LOG_DIR" => Some(root.join("lg").to_string_lossy().into_owned()),
        _ => None,
    })
    .expect("short isolated socket path");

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
            move |window, cx| cx.new(|cx| WellsAppView::new(paths, None, window, cx)),
        );
        let failed = failed.clone();
        cx.spawn(async move |cx| {
            let result = async {
                let window = task.await?;
                let screenshot = cx.update_window(window.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.render_to_image()
                })??;
                compare_or_update(&screenshot, &mode)
            }
            .await;
            let _ = std::fs::remove_dir_all(&root);
            if let Err(error) = &result {
                eprintln!("native GUI visual check failed: {error:#}");
                failed.store(true, Ordering::Relaxed);
            }
            cx.update(|cx| cx.quit());
            result
        })
        .detach_and_log_err(cx);
    });
    if failed_after_run.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}

fn compare_or_update(screenshot: &image::RgbaImage, mode: &str) -> anyhow::Result<()> {
    let baseline_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gui-baselines/workspace-empty.png");
    if mode == "update" {
        std::fs::create_dir_all(baseline_path.parent().unwrap())?;
        screenshot.save(&baseline_path)?;
        println!("updated native baseline: {}", baseline_path.display());
        return Ok(());
    }

    let baseline = image::open(&baseline_path)?.to_rgba8();
    anyhow::ensure!(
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
        anyhow::bail!(
            "native UI differs at {changed}/{total} pixels; diff: {}",
            diff_path.display()
        );
    }
    println!("native visual regression passed ({changed}/{total} pixels over tolerance)");
    Ok(())
}
