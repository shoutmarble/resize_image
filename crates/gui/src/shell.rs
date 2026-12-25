//! Window/tray lifecycle decisions, kept independent of iced so they can be tested.

use crate::cli::LaunchMode;

/// What a close or minimize request should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Destroy the window and keep the process alive in the tray.
    Hide,
    /// No tray is available, so closing the window ends the process.
    Exit,
}

/// Whether the main window should open during startup.
pub fn should_open_window_on_start(tray_active: bool, mode: LaunchMode) -> bool {
    !tray_active || mode == LaunchMode::Show
}

/// Close/minimize hides to the tray when the tray icon is alive.
pub fn close_action(tray_active: bool) -> CloseAction {
    if tray_active {
        CloseAction::Hide
    } else {
        CloseAction::Exit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_start_with_tray_keeps_the_window_closed() {
        assert!(!should_open_window_on_start(true, LaunchMode::Hidden));
    }

    #[test]
    fn show_flag_opens_the_window_even_with_tray() {
        assert!(should_open_window_on_start(true, LaunchMode::Show));
    }

    #[test]
    fn missing_tray_always_opens_the_window() {
        assert!(should_open_window_on_start(false, LaunchMode::Hidden));
        assert!(should_open_window_on_start(false, LaunchMode::Show));
    }

    #[test]
    fn close_hides_when_tray_is_active() {
        assert_eq!(close_action(true), CloseAction::Hide);
    }

    #[test]
    fn close_exits_when_tray_is_missing() {
        assert_eq!(close_action(false), CloseAction::Exit);
    }
}
