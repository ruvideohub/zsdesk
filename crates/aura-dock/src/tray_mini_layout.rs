//! Compact notification-area geometry, independent of Windows APIs.
pub const MAX_ICONS: usize = 7;
pub const SLOT: f32 = 26.0;
pub const CONTROL: f32 = 52.0;
pub const LANGUAGE: f32 = 38.0;
pub const CLOCK: f32 = 82.0;
pub const PAD: f32 = 5.0;
pub const HEIGHT: f32 = 36.0;

pub fn icon_capacity(monitor_width: i32, scale: f32) -> usize {
    let logical = (monitor_width.max(1) as f32 / scale.max(0.25)) - 16.0;
    // Reserve the control button, chevron, padding, and a margin for rounding.
    (((logical - CONTROL - LANGUAGE - CLOCK - SLOT - 2.0 * PAD - 2.0) / SLOT)
        .floor()
        .max(0.0) as usize)
        .min(MAX_ICONS)
}
pub fn width(count: usize, overflow: bool, scale: f32) -> i32 {
    ((2.0 * PAD + CONTROL + LANGUAGE + CLOCK + (count + usize::from(overflow)) as f32 * SLOT)
        * scale)
        .ceil() as i32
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
                if w as f32 >= (CONTROL + LANGUAGE + CLOCK + SLOT + 2.0 * PAD + 16.0) * scale {
                    assert!(width(count, true, scale) <= w - (16.0 * scale) as i32);
                }
            }
        }
    }
}
