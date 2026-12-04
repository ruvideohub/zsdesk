//! Compact notification-area geometry, independent of Windows APIs.
pub const MAX_ICONS: usize = 7;
pub const SLOT: f32 = 26.0;
pub const CONTROL: f32 = 52.0;
pub const BATTERY: f32 = 26.0;
pub const LANGUAGE: f32 = 38.0;
pub const CLOCK: f32 = 82.0;
pub const PAD: f32 = 5.0;
pub const HEIGHT: f32 = 36.0;

pub fn icon_capacity(monitor_width: i32, scale: f32) -> usize {
    let logical = (monitor_width.max(1) as f32 / scale.max(0.25)) - 16.0;
    // Reserve the control button, chevron, padding, and a margin for rounding.
    (((logical - CONTROL - BATTERY - LANGUAGE - CLOCK - SLOT - 2.0 * PAD - 2.0) / SLOT)
        .floor()
        .max(0.0) as usize)
        .min(MAX_ICONS)
}
pub fn width(count: usize, overflow: bool, battery: bool, scale: f32) -> i32 {
    ((2.0 * PAD
        + CONTROL
        + LANGUAGE
        + CLOCK
        + f32::from(u8::from(battery)) * BATTERY
        + (count + usize::from(overflow)) as f32 * SLOT)
        * scale)
        .ceil() as i32
}

/// Align the smaller island's bottom with the dock shelf, staying on the monitor.
pub fn aligned_bottom(shelf_bottom: i32, screen_top: i32, screen_bottom: i32, height: i32) -> i32 {
    let min_bottom = screen_top.saturating_add(height.max(0));
    shelf_bottom.clamp(min_bottom, screen_bottom.max(min_bottom))
}

/// Glyphs represent reported levels only, never a guessed connection or volume.
pub fn wifi_glyph(quality: Option<u8>) -> &'static str {
    match quality {
        Some(0..=33) => "\u{E872}",
        Some(34..=66) => "\u{E873}",
        Some(_) => "\u{E874}",
        None => "?",
    }
}
pub fn volume_glyph(volume: Option<f32>, muted: Option<bool>) -> &'static str {
    match (volume, muted) {
        (_, Some(true)) => "\u{E74F}",
        (Some(v), Some(false)) if v.is_finite() && v <= 0.0 => "\u{E992}",
        (Some(v), Some(false)) if v.is_finite() && v <= 0.33 => "\u{E993}",
        (Some(v), Some(false)) if v.is_finite() && v <= 0.66 => "\u{E994}",
        (Some(v), Some(false)) if v.is_finite() => "\u{E995}",
        _ => "?",
    }
}
pub fn battery_glyph(percent: u8, charging: bool) -> String {
    let level = (percent.min(100) as u32 / 10).min(9);
    let base = if charging { 0xE85A } else { 0xE850 };
    char::from_u32(base + level).unwrap_or('?').to_string()
}

/// Coalesce wheel input while the single service worker is busy. At most one
/// adjustment can be in its queue; accumulated input is bounded to 100%.
#[derive(Default)]
pub struct VolumeWheel {
    remainder: i32,
    pending: i32,
    in_flight: bool,
}
impl VolumeWheel {
    pub fn push(&mut self, delta: i16) -> Option<i32> {
        self.remainder += i32::from(delta);
        self.pending = (self.pending + self.remainder / 120).clamp(-50, 50);
        self.remainder %= 120;
        self.next()
    }
    pub fn complete(&mut self) -> Option<i32> {
        self.in_flight = false;
        self.next()
    }
    fn next(&mut self) -> Option<i32> {
        if self.in_flight || self.pending == 0 {
            return None;
        }
        self.in_flight = true;
        Some(std::mem::take(&mut self.pending))
    }
}

/// Some input methods use temporary identifiers that cannot safely be mapped to a language.
pub fn usable_language_id(id: u32) -> bool {
    !matches!(id, 0 | 0x2000 | 0x2400)
}

/// A compact unambiguous ISO 639-2 language code for the fixed-width strip.
pub fn language_label(code: &str) -> Option<String> {
    let label = code.to_ascii_uppercase();
    (label.len() == 3 && label.bytes().all(|b| b.is_ascii_uppercase())).then_some(label)
}

/// Cycle only layouts Windows actually returned; no switch with fewer than two.
pub fn next_layout(layouts: &[isize], current: isize) -> Option<isize> {
    if layouts.len() < 2 {
        return None;
    }
    let next = layouts
        .iter()
        .position(|&layout| layout == current)
        .map(|i| (i + 1) % layouts.len())
        .unwrap_or(0);
    Some(layouts[next])
}

/// Time displayed in the always-visible system strip. Preferences are shared
/// with the existing clock and never modify them.
pub fn clock(hour: u16, minute: u16, second: u16, hour12: bool, seconds: bool) -> String {
    let h = if hour12 {
        let h = hour % 12;
        if h == 0 {
            12
        } else {
            h
        }
    } else {
        hour
    };
    let mut text = if hour12 {
        format!("{h}:{minute:02}")
    } else {
        format!("{h:02}:{minute:02}")
    };
    if seconds {
        text.push_str(&format!(":{second:02}"));
    }
    if hour12 {
        text.push_str(if hour < 12 { " AM" } else { " PM" });
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn island_follows_the_shelf_bottom_not_the_screen_edge() {
        assert_eq!(super::aligned_bottom(1032, 0, 1080, 36), 1032);
        assert_eq!(super::aligned_bottom(-500, -1080, 0, 48), -500);
        assert_eq!(super::aligned_bottom(-1100, -1080, 0, 48), -1032);
        assert_eq!(super::aligned_bottom(2000, 0, 1080, 36), 1080);
    }

    use super::*;
    #[test]
    fn language_labels_never_guess_unknown_or_transient_ids() {
        assert!(usable_language_id(0x0409));
        assert!(usable_language_id(0x0419));
        assert!(!usable_language_id(0));
        assert!(!usable_language_id(0x2000));
        assert!(!usable_language_id(0x2400));
        assert_eq!(language_label("eng").as_deref(), Some("ENG"));
        assert_eq!(language_label("rus").as_deref(), Some("RUS"));
        assert_eq!(language_label(""), None);
        assert_eq!(language_label("en-US"), None);
        assert_eq!(language_label("рyс"), None);
    }
    #[test]
    fn status_glyphs_follow_real_values() {
        assert_eq!(wifi_glyph(None), "?");
        assert_ne!(wifi_glyph(Some(10)), wifi_glyph(Some(90)));
        assert_eq!(volume_glyph(None, None), "?");
        assert_eq!(volume_glyph(Some(0.8), Some(true)), "\u{E74F}");
        assert_ne!(
            volume_glyph(Some(0.1), Some(false)),
            volume_glyph(Some(0.9), Some(false))
        );
        assert_eq!(volume_glyph(Some(f32::NAN), Some(false)), "?");
        assert_ne!(battery_glyph(20, false), battery_glyph(90, false));
        assert_ne!(battery_glyph(20, true), battery_glyph(20, false));
    }
    #[test]
    fn wheel_coalesces_and_bounds_queued_work() {
        let mut w = VolumeWheel::default();
        assert_eq!(w.push(60), None);
        assert_eq!(w.push(60), Some(1));
        for _ in 0..100 {
            assert_eq!(w.push(120), None);
        }
        assert_eq!(w.complete(), Some(50));
        assert_eq!(w.complete(), None);
        assert_eq!(w.push(-120), Some(-1));
        assert_eq!(w.complete(), None);
    }
    #[test]
    fn cycles_installed_layouts_without_switching_a_single_one() {
        assert_eq!(next_layout(&[], 1), None);
        assert_eq!(next_layout(&[1], 1), None);
        assert_eq!(next_layout(&[1, 2, 3], 1), Some(2));
        assert_eq!(next_layout(&[1, 2, 3], 3), Some(1));
        assert_eq!(next_layout(&[1, 2], 9), Some(1));
    }
    #[test]
    fn clock_obeys_existing_preferences() {
        assert_eq!(clock(0, 5, 9, false, false), "00:05");
        assert_eq!(clock(0, 5, 9, true, false), "12:05 AM");
        assert_eq!(clock(13, 5, 9, true, true), "1:05:09 PM");
        assert_eq!(clock(23, 5, 9, false, true), "23:05:09");
    }
    #[test]
    fn reserves_room_for_button_and_overflow_on_small_or_scaled_screens() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for w in [200, 320, 800, 1920] {
                let count = icon_capacity(w, scale);
                assert!(count <= MAX_ICONS);
                if w as f32
                    >= (CONTROL + BATTERY + LANGUAGE + CLOCK + SLOT + 2.0 * PAD + 16.0) * scale
                {
                    assert!(width(count, true, true, scale) <= w - (16.0 * scale) as i32);
                }
            }
        }
    }
}
