//! Input geometry and two-stage safety guard for the desktop power widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { SignOut, Restart, ShutDown }

/// Buttons share the same coordinates with the renderer, in device-independent pixels.
pub fn hit(x: f32, y: f32) -> Option<Action> {
    if !(74.0..134.0).contains(&y) { return None; }
    if (18.0..92.0).contains(&x) { Some(Action::SignOut) }
    else if (97.0..171.0).contains(&x) { Some(Action::Restart) }
    else if (176.0..250.0).contains(&x) { Some(Action::ShutDown) }
    else { None }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Guard { unlocked_at: Option<u64> }
impl Guard {
    pub fn is_locked(self) -> bool { self.unlocked_at.is_none() }
    /// A click on a locked card only unlocks. Ignore a second click within the
    /// system double-click interval. A valid action relocks before confirmation.
    pub fn click(&mut self, action: Option<Action>, now_ms: u64, double_click_ms: u64) -> Option<Action> {
        match self.unlocked_at {
            None => { self.unlocked_at = Some(now_ms); None }
            Some(at) if now_ms.saturating_sub(at) < double_click_ms.max(300) => None,
            Some(_) => {
                self.unlocked_at = None;
                action
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn unlock_and_confirmation_are_separate_from_double_clicks() {
        let mut g = Guard::default();
        assert!(g.is_locked());
        assert_eq!(g.click(Some(Action::ShutDown), 1000, 500), None);
        assert!(!g.is_locked());
        assert_eq!(g.click(Some(Action::ShutDown), 1400, 500), None);
        assert!(!g.is_locked());
        assert_eq!(g.click(Some(Action::ShutDown), 1500, 500), Some(Action::ShutDown));
        assert!(g.is_locked());
        assert_eq!(g.click(Some(Action::Restart), 1510, 500), None);
    }
    #[test] fn no_button_click_relocks_and_each_action_is_distinct() {
        for action in [Action::SignOut, Action::Restart, Action::ShutDown] {
            let mut g = Guard::default();
            assert_eq!(g.click(None, 0, 0), None);
            assert_eq!(g.click(Some(action), 300, 0), Some(action));
            assert!(g.is_locked());
        }
        let mut g = Guard::default();
        g.click(None, 0, 500); g.click(None, 500, 500);
        assert!(g.is_locked());
    }
    #[test] fn hit_rectangles_match_three_buttons_and_reject_invalid_coordinates() {
        assert_eq!(hit(18.0, 74.0), Some(Action::SignOut));
        assert_eq!(hit(100.0, 100.0), Some(Action::Restart));
        assert_eq!(hit(249.9, 133.9), Some(Action::ShutDown));
        assert_eq!(hit(92.0, 100.0), None);
        assert_eq!(hit(250.0, 100.0), None);
        assert_eq!(hit(200.0, 134.0), None);
        assert_eq!(hit(f32::NAN, 100.0), None);
    }
}
