//! Gregorian month arithmetic for the mini-calendar, independent of Win32.
pub fn shift_month(year: u32, month: u32, delta: i32) -> (u32, u32) {
    // Windows SYSTEMTIME is defined for 1601 through 30827; keep the UI's
    // deliberately smaller range, so dates and month labels always fit.
    let index = (year as i64 * 12 + month.saturating_sub(1) as i64 + delta as i64)
        .clamp(1601 * 12, 9999 * 12 + 11);
    ((index / 12) as u32, (index % 12 + 1) as u32)
}
pub fn days(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        _ => 28,
    }
}
/// Gregorian weekday of the first day: Sunday=0.
pub fn first_weekday(year: u32, month: u32) -> u32 {
    let table = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = year - u32::from(month < 3);
    (y + y / 4 - y / 100 + y / 400 + table[(month - 1) as usize] + 1) % 7
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn months_roll_and_are_bounded() {
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
        assert_eq!(shift_month(1601, 1, -1), (1601, 1));
        assert_eq!(shift_month(9999, 12, 1), (9999, 12));
    }
    #[test]
    fn leap_year_and_weekday() {
        assert_eq!(days(2024, 2), 29);
        assert_eq!(days(2100, 2), 28);
        assert_eq!(days(2000, 2), 29);
        assert_eq!(first_weekday(2026, 11), 0);
        assert_eq!(first_weekday(2026, 12), 2);
        assert_eq!(first_weekday(2024, 2), 4);
    }
}
