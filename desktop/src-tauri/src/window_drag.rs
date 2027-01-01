//! Window dragging on macOS 27, where the system's own drag call does nothing.
//! The why and the native half are in `window_drag_mac.m`.

extern "C" {
    fn clipy_install_window_drag() -> std::ffi::c_int;
}

/// Call once on the main thread, after the first window exists.
pub(crate) fn install() {
    if unsafe { clipy_install_window_drag() } < 0 {
        tracing::warn!("window dragging not installed: tao's window class is missing");
    }
}

#[cfg(test)]
mod tests {
    #[repr(C)]
    #[derive(Debug, PartialEq)]
    struct Point {
        x: f64,
        y: f64,
    }

    extern "C" {
        fn clipy_window_drag_origin(pointer: Point, grab: Point, height: f64, top: f64) -> Point;
    }

    fn origin(pointer: (f64, f64)) -> Point {
        let (pointer, grab) = (Point { x: pointer.0, y: pointer.1 }, Point { x: 120.0, y: 100.0 });
        unsafe { clipy_window_drag_origin(pointer, grab, 240.0, 1130.0) }
    }

    #[test]
    fn the_pointer_stays_on_the_spot_it_grabbed() {
        assert_eq!(origin((620.0, 500.0)), Point { x: 500.0, y: 400.0 });
    }

    #[test]
    fn the_top_edge_stops_at_the_menu_bar_and_other_edges_may_leave() {
        assert_eq!(origin((620.0, 1160.0)), Point { x: 500.0, y: 890.0 });
        assert_eq!(origin((20.0, 10.0)), Point { x: -100.0, y: -90.0 });
    }
}
