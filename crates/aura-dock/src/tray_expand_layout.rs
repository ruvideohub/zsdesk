//! Screen-bounded tray pagination and vertical placement, independent of Win32.
use std::ops::Range;
pub const CELL: f32 = 26.0;
pub const PAD: f32 = 5.0;
pub const HEIGHT: f32 = 36.0;
pub const ANIM_MS: u32 = 170;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub page: usize,
    pub pages: usize,
    pub start: usize,
    pub end: usize,
    pub controls: bool,
}
impl Page {
    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }
    pub fn count(&self) -> usize {
        self.end - self.start
    }
    pub fn slots(&self) -> usize {
        self.count() + if self.controls { 2 } else { 0 }
    }
}
/// At least one app slot plus both page buttons. A caller may reduce the
/// scale when the monitor is extremely narrow to keep all controls reachable.
pub fn page(len: usize, logical_width: f32, requested: usize) -> Page {
    let slots = (((logical_width - 2.0 * PAD) / CELL).floor().max(3.0) as usize).min(48);
    let controls = len > slots;
    let capacity = if controls { slots - 2 } else { slots };
    let pages = len.saturating_add(capacity - 1) / capacity;
    let page = requested.min(pages.saturating_sub(1));
    let start = (page * capacity).min(len);
    Page {
        page,
        pages,
        start,
        end: start.saturating_add(capacity).min(len),
        controls,
    }
}
pub fn logical_width(p: &Page) -> f32 {
    2.0 * PAD + p.slots() as f32 * CELL
}
/// Align a vertical drawer with the island; open away from the screen edge.
pub fn vertical_origin(
    anchor_left: i32,
    anchor_top: i32,
    anchor_bottom: i32,
    screen: (i32, i32, i32, i32),
    size: (i32, i32),
    top_panel: bool,
) -> (i32, i32) {
    let (left, top, right, bottom) = screen;
    let (w, h) = size;
    let x = anchor_left.clamp(left, (right - w).max(left));
    let y = if top_panel {
        anchor_bottom
    } else {
        anchor_top - h
    };
    (x, y.clamp(top, (bottom - h).max(top)))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_icon_remains_reachable_on_small_and_scaled_screens() {
        for width in [88.0, 120.0, 300.0, 800.0, 2000.0] {
            for len in 0..300 {
                let first = page(len, width, 0);
                let items: Vec<_> = (0..first.pages)
                    .flat_map(|i| page(len, width, i).range())
                    .collect();
                assert_eq!(items, (0..len).collect::<Vec<_>>());
                assert!(logical_width(&first) <= width || width < 2.0 * PAD + 3.0 * CELL);
                assert_eq!(page(len, width, usize::MAX).end, len);
            }
        }
    }
    #[test]
    fn vertical_drawer_attaches_to_the_island_on_both_edges() {
        let screen = (-1920, -100, 0, 980);
        assert_eq!(
            vertical_origin(-400, 900, 936, screen, (36, 260), false),
            (-400, 640)
        );
        assert_eq!(
            vertical_origin(-400, -80, -44, screen, (36, 260), true),
            (-400, -44)
        );
        assert_eq!(
            vertical_origin(-5, -80, -44, screen, (36, 260), true),
            (-36, -44)
        );
        assert_eq!(
            vertical_origin(-400, 0, 36, screen, (36, 300), false),
            (-400, -100)
        );
    }
    #[test]
    fn no_page_buttons_when_all_icons_fit() {
        assert!(!page(3, 100.0, 0).controls);
        let p = page(10, 100.0, 0);
        assert!(p.controls);
        assert_eq!(p.count(), 1);
    }
}
