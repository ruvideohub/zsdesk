//! Gentle edge alignment while dragging a desktop widget. Existing positions are
//! never changed until the user moves a widget. Coordinates are physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }

fn near(a0: i32, a1: i32, b0: i32, b1: i32, distance: i32) -> bool {
    a0 as i64 <= b1 as i64 + distance as i64 && b0 as i64 <= a1 as i64 + distance as i64
}

fn best(value: i32, candidates: impl IntoIterator<Item = i32>, threshold: i32) -> i32 {
    candidates.into_iter().filter_map(|v| {
        let delta = (v as i64 - value as i64).abs();
        (delta <= threshold as i64).then_some((delta, v))
    }).min_by_key(|(delta, _)| *delta).map_or(value, |(_, v)| v)
}

/// Snap to screen edges and nearby visible widgets. On each axis the closest
/// edge wins, and the result is always clamped back onto the display.
pub fn snap(x: i32, y: i32, w: i32, h: i32, monitor: Rect, others: &[Rect], threshold: i32) -> (i32, i32) {
    let (w, h, threshold) = (w.max(1), h.max(1), threshold.max(0));
    let max_x = monitor.right.saturating_sub(w).max(monitor.left);
    let max_y = monitor.bottom.saturating_sub(h).max(monitor.top);
    let x = x.clamp(monitor.left, max_x);
    let y = y.clamp(monitor.top, max_y);
    let mut xs = vec![monitor.left, max_x];
    let mut ys = vec![monitor.top, max_y];
    for r in others {
        if near(y, y.saturating_add(h), r.top, r.bottom, threshold.saturating_mul(8)) {
            xs.extend([r.left, r.right.saturating_sub(w), r.right, r.left.saturating_sub(w)]);
        }
        if near(x, x.saturating_add(w), r.left, r.right, threshold.saturating_mul(8)) {
            ys.extend([r.top, r.bottom.saturating_sub(h), r.bottom, r.top.saturating_sub(h)]);
        }
    }
    (best(x, xs.into_iter().filter(|v| *v >= monitor.left && *v <= max_x), threshold),
     best(y, ys.into_iter().filter(|v| *v >= monitor.top && *v <= max_y), threshold))
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: Rect = Rect { left: -1000, top: 0, right: 1000, bottom: 900 };
    const NEIGHBOR: Rect = Rect { left: 100, top: 100, right: 368, bottom: 268 };
    #[test] fn aligns_edges_without_moving_distant_points() {
        assert_eq!(snap(105, 300, 268, 168, SCREEN, &[NEIGHBOR], 8), (100, 300));
        assert_eq!(snap(120, 300, 268, 168, SCREEN, &[NEIGHBOR], 8), (120, 300));
        assert_eq!(snap(372, 102, 268, 168, SCREEN, &[NEIGHBOR], 8), (368, 100));
        assert_eq!(snap(105, 700, 268, 168, SCREEN, &[NEIGHBOR], 8), (105, 700));
    }
    #[test] fn snaps_to_screen_and_clamps_offscreen() {
        assert_eq!(snap(-994, 4, 268, 168, SCREEN, &[], 8), (-1000, 0));
        assert_eq!(snap(5000, 5000, 268, 168, SCREEN, &[], 8), (732, 732));
        assert_eq!(snap(-2000, -10, 3000, 1000, SCREEN, &[], 8), (-1000, 0));
    }
    #[test] fn chooses_nearest_of_multiple_edges() {
        let b = Rect { left: 104, top: 300, right: 372, bottom: 468 };
        assert_eq!(snap(103, 500, 268, 168, SCREEN, &[NEIGHBOR, b], 8).0, 104);
    }
}
