//! Pure ordering rule: enumeration is front to back; ignore shell and other cards.
/// These windows belong to the desktop layer, not the application band.
pub fn desktop_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" |
        "AuraExplorerDesktopClock" | "AuraExplorerDesktopSystem" | "SysShadow" |
        "AuraFences.Native.Fence" | "AuraFences.DesktopReturnDrop" |
        "AuraFences.Shadow" | "AuraFences.GlassLayer")
}

/// Index of the lowest eligible window underneath this card, if it needs lowering.
pub fn last_below(card: usize, eligible: &[bool]) -> Option<usize> {
    eligible.iter().enumerate().skip(card.saturating_add(1)).rev()
        .find_map(|(index, &include)| include.then_some(index))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fences_and_their_drop_surface_are_not_applications() {
        for class in ["AuraFences.Native.Fence", "AuraFences.DesktopReturnDrop", "AuraExplorerDesktopClock", "AuraExplorerDesktopSystem"] {
            assert!(desktop_class(class), "{class}");
        }
        assert!(!desktop_class("Notepad"));
        assert!(!desktop_class("AuraExplorerDock"));
    }
    #[test]
    fn lowers_below_the_lowest_app_but_not_behind_desktop() {
        // App, card, app, app, shell desktop (in z order).
        assert_eq!(last_below(1, &[true, false, true, true, false]), Some(3));
        assert_eq!(last_below(3, &[true, true, true, false, false]), None);
        // Cards and desktop are ineligible; no unnecessary reshuffle.
        assert_eq!(last_below(0, &[false, false, false]), None);
        assert_eq!(last_below(99, &[true, true]), None);
    }
}
