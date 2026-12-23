use std::path::Path;

use gpui::{Bounds, WindowBounds, point, px, size};

use super::manifest::{WindowMode, WindowSnapshot, load_manifest};

#[must_use]
pub fn window_snapshot(bounds: WindowBounds) -> WindowSnapshot {
    let (mode, rect) = match bounds {
        WindowBounds::Windowed(rect) => (WindowMode::Windowed, rect),
        WindowBounds::Maximized(rect) => (WindowMode::Maximized, rect),
        WindowBounds::Fullscreen(rect) => (WindowMode::Fullscreen, rect),
    };
    WindowSnapshot {
        mode,
        x: rect.origin.x.as_f32(),
        y: rect.origin.y.as_f32(),
        width: rect.size.width.as_f32(),
        height: rect.size.height.as_f32(),
    }
}

#[must_use]
pub fn window_bounds(window: &WindowSnapshot) -> WindowBounds {
    let rect = Bounds::new(
        point(px(window.x), px(window.y)),
        size(px(window.width), px(window.height)),
    );
    match window.mode {
        WindowMode::Windowed => WindowBounds::Windowed(rect),
        WindowMode::Maximized => WindowBounds::Maximized(rect),
        WindowMode::Fullscreen => WindowBounds::Fullscreen(rect),
    }
}

#[must_use]
pub fn restored_window_bounds(state_dir: &Path) -> Option<WindowBounds> {
    let window = load_manifest(state_dir).ok().flatten()?.window?;
    let usable = window.width >= 200.0 && window.height >= 150.0;
    usable.then(|| window_bounds(&window))
}
