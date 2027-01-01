//! Moving and resizing a window that has no frame from the system.
//!
//! macOS and Windows do both by themselves once they know the area. A Linux desktop
//! does it only when asked, and GNOME draws no frame at all, so on Linux the whole frame
//! is ours.

use gpui::{
    deferred, div, prelude::*, px, AnyElement, CursorStyle, Decorations, Div, MouseButton, Pixels,
    ResizeEdge, Window, WindowControlArea,
};
use std::cell::Cell;

/// How far from the edge the pointer takes hold of it.
const EDGE: Pixels = px(5.);
/// Along each side from the corner, which is harder to hit.
const CORNER: Pixels = px(14.);

thread_local! {
    /// The pointer went down on a title bar and has not moved since.
    static HELD: Cell<bool> = const { Cell::new(false) };
}

/// Dragging `area` moves the window. On Linux a double click also maximizes it, and the
/// right button opens the desktop's menu for the window.
pub fn drags_window(area: Div) -> Div {
    let area = area.window_control_area(WindowControlArea::Drag);
    if !cfg!(target_os = "linux") {
        return area;
    }
    // Only a real drag starts the move: the desktop then takes the pointer, and a double
    // click would never arrive.
    area.on_mouse_down(MouseButton::Left, |e, window, _| {
        HELD.set(e.click_count == 1);
        if e.click_count == 2 {
            window.zoom_window();
        }
    })
    .on_mouse_up(MouseButton::Left, |_, _, _| HELD.set(false))
    .on_mouse_up_out(MouseButton::Left, |_, _, _| HELD.set(false))
    .on_mouse_move(|e, window, _| {
        if e.pressed_button == Some(MouseButton::Left) && HELD.take() {
            window.start_window_move();
        }
    })
    .on_mouse_down(MouseButton::Right, |e, window, _| {
        window.show_window_menu(e.position);
    })
}

/// Linux only, and nothing if the desktop has drawn a frame anyway.
pub fn draws_frame(window: &Window) -> bool {
    cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// Edges that resize the window, with a line that parts it from what is behind it. They
/// go over everything else in it.
pub fn window_edges(window: &Window, line: gpui::Hsla) -> Option<AnyElement> {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return None;
    };
    if !cfg!(target_os = "linux") || window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    use ResizeEdge::*;
    let (up_down, left_right) = (CursorStyle::ResizeUpDown, CursorStyle::ResizeLeftRight);
    let (falling, rising) = (
        CursorStyle::ResizeUpLeftDownRight,
        CursorStyle::ResizeUpRightDownLeft,
    );
    let at = |edge: ResizeEdge, cursor| {
        let d = div().absolute().occlude().cursor(cursor).on_mouse_down(
            MouseButton::Left,
            move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            },
        );
        match edge {
            Top => d.top_0().left(CORNER).right(CORNER).h(EDGE),
            Bottom => d.bottom_0().left(CORNER).right(CORNER).h(EDGE),
            Left => d.left_0().top(CORNER).bottom(CORNER).w(EDGE),
            Right => d.right_0().top(CORNER).bottom(CORNER).w(EDGE),
            TopLeft => d.top_0().left_0(),
            TopRight => d.top_0().right_0(),
            BottomLeft => d.bottom_0().left_0(),
            BottomRight => d.bottom_0().right_0(),
        }
    };
    // Two thin strips, so a corner takes no clicks from what lies next to it.
    let corner = |edge, cursor| {
        [
            at(edge, cursor).w(CORNER).h(EDGE),
            at(edge, cursor).w(EDGE).h(CORNER),
        ]
    };
    let (top, bottom) = (!tiling.top, !tiling.bottom);
    let (left, right) = (!tiling.left, !tiling.right);
    let sides = [
        (top, Top, up_down),
        (bottom, Bottom, up_down),
        (left, Left, left_right),
        (right, Right, left_right),
    ];
    let corners = [
        (top && left, TopLeft, falling),
        (bottom && right, BottomRight, falling),
        (top && right, TopRight, rising),
        (bottom && left, BottomLeft, rising),
    ];
    let free = |(free, edge, cursor): (bool, _, _)| free.then_some((edge, cursor));
    let edges = div()
        .absolute()
        .inset_0()
        .border_color(line)
        .when(top, |d| d.border_t_1())
        .when(bottom, |d| d.border_b_1())
        .when(left, |d| d.border_l_1())
        .when(right, |d| d.border_r_1())
        .children(sides.into_iter().filter_map(free).map(|(e, c)| at(e, c)))
        .children(
            corners
                .into_iter()
                .filter_map(free)
                .flat_map(|(e, c)| corner(e, c)),
        );
    Some(deferred(edges).with_priority(100).into_any_element())
}
