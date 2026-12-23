//! Entry point for the native macOS `wells-app` GPUI desktop client.

use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions, point,
    prelude::*, px, size,
};
use gpui_platform::application;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;
use wells_app::{WellsAppView, WorkspaceLayout};
use wells_core::desktop_control::{
    DEFAULT_WINDOW_REPLY_TIMEOUT, DesktopControlHub, DesktopControlServer, DesktopServerInfo,
    desktop_socket_path, remove_stale_desktop_sockets,
};
use wells_core::{BINARY_VERSION, RuntimePaths, is_process_alive};

const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/AppIcon.png");

actions!(wells_app, [QuitApp]);

fn main() {
    let paths = RuntimePaths::resolve(None).unwrap_or_else(|err| {
        eprintln!("wells-app: failed to resolve runtime paths: {err}");
        std::process::exit(1);
    });
    let layout_path = WorkspaceLayout::default_layout_path();
    let desktop_hub = DesktopControlHub::default();
    let desktop_server = start_desktop_control(&paths, &desktop_hub);

    application().run(move |cx: &mut App| {
        install_dock_icon();
        cx.bind_keys([KeyBinding::new("cmd-q", QuitApp, None)]);
        cx.on_action(|_: &QuitApp, cx| cx.quit());
        let desktop_server = std::cell::RefCell::new(desktop_server);
        cx.on_app_quit(move |_| {
            drop(desktop_server.take());
            async {}
        })
        .detach();
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds =
            wells_app::relaunch::restored_window_bounds(&paths.state_dir).unwrap_or_else(|| {
                WindowBounds::Windowed(Bounds::centered(None, size(px(1280.0), px(820.0)), cx))
            });
        let window_options = WindowOptions {
            window_bounds: Some(bounds),
            titlebar: Some(TitlebarOptions {
                title: Some("wells".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.0), px(14.0))),
            }),
            ..Default::default()
        };

        let paths = paths.clone();
        let layout_path = layout_path.clone();
        let desktop_hub = desktop_hub.clone();
        cx.open_window(window_options, move |window, cx| {
            cx.new(|cx| {
                let mut view = WellsAppView::new(paths, layout_path, window, cx);
                view.attach_desktop_control(&desktop_hub, window, cx);
                view
            })
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn start_desktop_control(
    paths: &RuntimePaths,
    hub: &DesktopControlHub,
) -> Option<DesktopControlServer> {
    let pid = std::process::id();
    if let Err(err) = paths.ensure_dirs() {
        eprintln!(
            "wells-app: desktop control disabled, cannot prepare runtime dirs for {}: {err}",
            paths.socket_path.display()
        );
        return None;
    }
    match remove_stale_desktop_sockets(&paths.socket_path, pid, is_process_alive) {
        Ok(removed) => {
            for path in removed {
                eprintln!("wells-app: removed stale desktop socket {}", path.display());
            }
        }
        Err(err) => eprintln!("wells-app: failed to sweep stale desktop sockets: {err}"),
    }
    let info = DesktopServerInfo {
        pid,
        app_version: BINARY_VERSION.to_owned(),
    };
    let path = desktop_socket_path(&paths.socket_path, pid);
    match DesktopControlServer::start(
        path.clone(),
        hub.clone(),
        info,
        DEFAULT_WINDOW_REPLY_TIMEOUT,
    ) {
        Ok(server) => Some(server),
        Err(err) => {
            eprintln!(
                "wells-app: desktop control disabled, cannot bind {}: {err}",
                path.display()
            );
            None
        }
    }
}

fn install_dock_icon() {
    let Some(marker) = MainThreadMarker::new() else {
        return;
    };
    let data =
        unsafe { NSData::dataWithBytes_length(APP_ICON_PNG.as_ptr().cast(), APP_ICON_PNG.len()) };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    let app = NSApplication::sharedApplication(marker);
    unsafe { app.setApplicationIconImage(Some(&image)) }
}
