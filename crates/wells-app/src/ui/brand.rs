use std::sync::{Arc, LazyLock};

use gpui::{Div, Image, ImageFormat, div, img, prelude::*, px};
use wells_protocol::AgentKind;

macro_rules! brand_asset {
    ($name:ident, $file:literal) => {
        static $name: LazyLock<Arc<Image>> = LazyLock::new(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!(concat!("../../../../assets/agents/", $file)).to_vec(),
            ))
        });
    };
}

brand_asset!(ANTIGRAVITY, "antigravity-color.svg");
brand_asset!(CLAUDE, "claude-color.svg");
brand_asset!(CODEX, "codex-color.svg");
brand_asset!(CURSOR, "cursor.svg");
brand_asset!(GEMINI, "gemini-color.svg");
brand_asset!(GROK, "grok.svg");
brand_asset!(OPENCODE, "opencode.svg");

pub(super) fn icon(kind: &AgentKind, size: f32) -> Div {
    let image = match kind {
        AgentKind::Agy => &ANTIGRAVITY,
        AgentKind::Claude => &CLAUDE,
        AgentKind::Codex => &CODEX,
        AgentKind::Cursor => &CURSOR,
        AgentKind::Gemini => &GEMINI,
        AgentKind::Grok => &GROK,
        AgentKind::Opencode => &OPENCODE,
        AgentKind::Shell => return fallback("$", size),
        AgentKind::Custom(_) => return fallback("◇", size),
    };
    div()
        .size(px(size))
        .flex_none()
        .child(img(Arc::clone(image)).size_full())
}

fn fallback(glyph: &'static str, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 0.85))
        .child(glyph)
}
