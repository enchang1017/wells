use gpui::{
    BorderStyle, Bounds, Div, PathBuilder, Pixels, Point, Window, canvas, div, point, prelude::*,
    px, quad, rgb, size,
};

use super::widgets::lane_color;
use crate::review::{Edge, GraphRow};

pub(super) const ROW_H: f32 = 28.0;
pub(super) const LANE_W: f32 = 16.0;
const PAD: f32 = 12.0;
const STROKE: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeKind {
    Commit,
    Merge,
    Head,
    Wip,
}

pub(super) fn graph_width(lanes: usize) -> f32 {
    PAD * 2.0 + LANE_W * lanes.saturating_sub(1) as f32
}

fn lane_x(bounds: &Bounds<Pixels>, lane: usize) -> Pixels {
    bounds.origin.x + px(PAD + lane as f32 * LANE_W)
}

fn paint_edge(window: &mut Window, bounds: &Bounds<Pixels>, edge: &Edge, upper: bool) {
    let mid = bounds.origin.y + bounds.size.height / 2.0;
    let (top, bottom) = if upper {
        (bounds.origin.y, mid)
    } else {
        (mid, bounds.origin.y + bounds.size.height)
    };
    let start = point(lane_x(bounds, edge.from), top);
    let end = point(lane_x(bounds, edge.to), bottom);
    let mut builder = PathBuilder::stroke(px(STROKE));
    if edge.dashed {
        builder = builder.dash_array(&[px(3.0), px(3.0)]);
    }
    builder.move_to(start);
    if edge.from == edge.to {
        builder.line_to(end);
    } else {
        let bend = |p: Point<Pixels>, y: Pixels| point(p.x, y);
        builder.cubic_bezier_to(end, bend(start, bottom), bend(end, top));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, rgb(lane_color(edge.color)));
    }
}

fn circle(center: Point<Pixels>, radius: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(center.x - px(radius), center.y - px(radius)),
        size(px(radius * 2.0), px(radius * 2.0)),
    )
}

fn paint_node(
    window: &mut Window,
    bounds: &Bounds<Pixels>,
    row: &GraphRow,
    kind: NodeKind,
    fill: u32,
) {
    let center = point(
        lane_x(bounds, row.lane),
        bounds.origin.y + bounds.size.height / 2.0,
    );
    let color = rgb(lane_color(row.color));
    let ring = |radius: f32, width: f32, style: BorderStyle| {
        quad(
            circle(center, radius),
            px(radius),
            rgb(fill),
            px(width),
            color,
            style,
        )
    };
    match kind {
        NodeKind::Commit => window.paint_quad(quad(
            circle(center, 4.5),
            px(4.5),
            color,
            px(0.0),
            color,
            BorderStyle::Solid,
        )),
        NodeKind::Merge => window.paint_quad(ring(4.5, 2.0, BorderStyle::Solid)),
        NodeKind::Wip => window.paint_quad(ring(5.5, 1.5, BorderStyle::Dashed)),
        NodeKind::Head => {
            window.paint_quad(ring(6.5, 2.0, BorderStyle::Solid));
            window.paint_quad(quad(
                circle(center, 3.0),
                px(3.0),
                color,
                px(0.0),
                color,
                BorderStyle::Solid,
            ));
        }
    }
}

/// One row of the commit graph: lane lines and curves, then the commit dot.
pub(super) fn graph_cell(row: GraphRow, kind: NodeKind, fill: u32, width: f32) -> Div {
    div()
        .w(px(width))
        .h_full()
        .flex_none()
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    for edge in &row.upper {
                        paint_edge(window, &bounds, edge, true);
                    }
                    for edge in &row.lower {
                        paint_edge(window, &bounds, edge, false);
                    }
                    paint_node(window, &bounds, &row, kind, fill);
                },
            )
            .size_full(),
        )
}
