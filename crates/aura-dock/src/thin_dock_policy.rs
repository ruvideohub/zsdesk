//! Geometry and eligibility for a compact dock, without modifying saved preferences.
use std::collections::HashMap;

/// Remembers top-level maximized windows by handle and monitor. A placement event only
/// matters when the maximized bit changes, or a maximized window moves to another display.
#[derive(Default)]
pub struct MaximizedWindows {
    zoomed: HashMap<isize, isize>,
}

impl MaximizedWindows {
    pub fn clear(&mut self) {
        self.zoomed.clear();
    }

    pub fn seed(&mut self, windows: impl IntoIterator<Item = (isize, isize)>) {
        self.zoomed = windows.into_iter().collect();
    }

    pub fn observe(&mut self, window: isize, maximized: bool, monitor: isize) -> bool {
        match (self.zoomed.get(&window).copied(), maximized) {
            (None, false) => false,
            (None, true) => {
                self.zoomed.insert(window, monitor);
                true
            }
            (Some(_), false) => {
                self.zoomed.remove(&window);
                true
            }
            (Some(was), true) if was != monitor => {
                self.zoomed.insert(window, monitor);
                true
            }
            (Some(_), true) => false,
        }
    }

    pub fn remove(&mut self, window: isize) -> bool {
        self.zoomed.remove(&window).is_some()
    }
}

/// A maximized, visible, non-minimized application on this monitor requests compact mode.
pub fn compact_for_window(
    maximized: bool,
    visible: bool,
    minimized: bool,
    same_monitor: bool,
) -> bool {
    maximized && visible && !minimized && same_monitor
}
/// Fit the shelf to the system island's height, while leaving enough room around icons.
/// Heights are logical pixels; physical rounding is handled by the window layout.
pub fn compact_metrics(system_height: f32) -> (f32, f32) {
    let h = if system_height.is_finite() {
        system_height.clamp(1.0, 36.0)
    } else {
        36.0
    };
    let padding = (h * 5.0 / 36.0).min(5.0);
    (h - 2.0 * padding, padding)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracks_maximize_restore_move_and_destroy_without_event_spam() {
        let mut watched = MaximizedWindows::default();
        watched.seed([(10, 100)]);
        assert_eq!(
            watched.observe(10, true, 100),
            false,
            "ordinary placement while still maximized"
        );
        assert_eq!(watched.observe(10, false, 0), true, "restored");
        assert_eq!(
            watched.observe(10, false, 0),
            false,
            "ordinary non-maximized placement"
        );
        assert_eq!(
            watched.observe(10, true, 200),
            true,
            "maximized onto another monitor"
        );
        assert_eq!(
            watched.observe(10, true, 300),
            true,
            "maximized onto a third monitor"
        );
        assert_eq!(watched.observe(20, false, 0), false, "never maximized");
        assert_eq!(watched.observe(20, true, 200), true, "maximized newly");
        assert_eq!(watched.remove(20), true, "destroyed maximized window");
        assert_eq!(watched.remove(20), false, "destroyed twice");
    }

    #[test]
    fn only_a_visible_maximized_window_on_this_monitor_requests_compact() {
        assert!(compact_for_window(true, true, false, true));
        assert!(!compact_for_window(false, true, false, true));
        assert!(!compact_for_window(true, false, false, true));
        assert!(!compact_for_window(true, true, true, true));
        assert!(!compact_for_window(true, true, false, false));
    }
    #[test]
    fn shelf_matches_the_system_island_without_changing_the_saved_size() {
        for h in [1.0, 12.0, 24.0, 36.0, 80.0] {
            let (icon, padding) = compact_metrics(h);
            assert!(icon > 0.0 && padding >= 0.0);
            assert!((icon + 2.0 * padding - h.min(36.0)).abs() < 0.0001);
        }
        assert_eq!(compact_metrics(36.0), (26.0, 5.0));
        assert_eq!(compact_metrics(f32::NAN), (26.0, 5.0));
    }
}
