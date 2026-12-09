//! Overlays the sidebar opens over the screen - a peek, the keybind list, the
//! palettes - as Zellij popups (0.46). A floating pane is saved with the
//! session, so one open at the wrong moment came back after a restart, focused
//! and over everything; a popup is not saved at all.

use crate::format::truncate;

/// A rectangle of cells on the client's screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub cols: usize,
    pub rows: usize,
}

/// Where to ask for a popup: `(line, column, width, height)`, with the line and
/// column counted from `origin`, the top-left of the asking pane's content,
/// which is how Zellij reads them. `at` and `size` are percentages of `screen`.
///
/// Zellij never puts a popup above or left of the pane that asked for it, and
/// pulls one that would run off the screen back onto it (`place_popup`). So
/// from a sidebar on the right a popup sits against the right edge rather than
/// in the middle, and nothing asked from here can change that.
pub fn place(
    screen: Area,
    origin: (usize, usize),
    at: (usize, usize),
    size: (usize, usize),
) -> (usize, usize, usize, usize) {
    let x = screen.x + screen.cols * at.0 / 100;
    let y = screen.y + screen.rows * at.1 / 100;
    (
        y.saturating_sub(origin.1),
        x.saturating_sub(origin.0),
        (screen.cols * size.0 / 100).max(1),
        (screen.rows * size.1 / 100).max(1),
    )
}

/// The top and bottom of the border a popup draws around itself, `cols` wide,
/// with the title in the top as Zellij titles a pane. The sides are a `│` at
/// each end of the rows between.
pub fn frame(title: &str, cols: usize) -> (String, String) {
    if cols < 2 {
        return (String::new(), String::new());
    }
    let inner = cols - 2;
    let name = truncate(title, inner.saturating_sub(2));
    let label = if name.is_empty() {
        String::new()
    } else {
        format!(" {name} ")
    };
    let rule = inner.saturating_sub(label.chars().count());
    (
        format!("┌{label}{}┐", "─".repeat(rule)),
        format!("└{}┘", "─".repeat(inner)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area {
        x: 0,
        y: 0,
        cols: 200,
        rows: 50,
    };

    #[test]
    fn a_popup_is_asked_for_from_the_sidebar_that_opens_it() {
        // A sidebar on the left, its content one cell in from the frame.
        assert_eq!(place(SCREEN, (1, 1), (10, 10), (80, 80)), (4, 19, 160, 40));
    }

    #[test]
    fn a_popup_left_of_the_sidebar_is_asked_for_at_it_and_left_to_zellij() {
        // On the right: nothing to the left of the sidebar can be asked for.
        assert_eq!(place(SCREEN, (161, 1), (10, 10), (80, 80)), (4, 0, 160, 40));
    }

    #[test]
    fn a_popup_on_a_screen_below_a_tab_bar_counts_from_the_screen() {
        let screen = Area { y: 1, ..SCREEN };
        assert_eq!(place(screen, (0, 1), (10, 10), (80, 80)), (5, 20, 160, 40));
    }

    #[test]
    fn a_frame_is_as_wide_as_asked_with_the_title_in_it() {
        let (top, bottom) = frame("peek api", 16);
        assert_eq!(top, "┌ peek api ────┐");
        assert_eq!(bottom, "└──────────────┘");
        assert_eq!(top.chars().count(), 16);
    }

    #[test]
    fn a_title_too_long_for_its_frame_is_cut() {
        assert_eq!(frame("peek a-long-name", 10).0, "┌ peek … ┐");
        assert_eq!(frame("anything", 2).0, "┌┐");
        assert_eq!(frame("anything", 1).0, "");
    }
}
