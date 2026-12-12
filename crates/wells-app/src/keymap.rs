//! Key bindings from the Herdr macOS `keys.json` profile that Wells can implement.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Hide,
    HideOthers,
    ClosePane,
    CloseTab,
    NewTab,
    NewClaudeTab,
    SplitRight,
    SplitDown,
    NextTab,
    PreviousTab,
    NextAgent,
    PreviousAgent,
    ToggleSidebar,
    History,
    SelectTab(usize),
    GoLeft,
    GoRight,
    GoUp,
    GoDown,
    TerminalLineStart,
    TerminalLineEnd,
    TerminalClearLine,
    TerminalWordLeft,
    TerminalWordRight,
    TerminalDeleteWord,
}

/// Resolves a key chord using the user's Herdr macOS defaults. `platform` is Cmd on macOS.
pub(crate) fn resolve(
    platform: bool,
    shift: bool,
    control: bool,
    alt: bool,
    key: &str,
) -> Option<Action> {
    let key = key.to_ascii_lowercase();
    if control && !platform && !alt && key == "tab" {
        return Some(if shift {
            Action::PreviousTab
        } else {
            Action::NextTab
        });
    }
    if platform && !control {
        if alt && !shift {
            return match key.as_str() {
                "left" => Some(Action::GoLeft),
                "right" => Some(Action::GoRight),
                "up" => Some(Action::GoUp),
                "down" => Some(Action::GoDown),
                "h" => Some(Action::HideOthers),
                _ => None,
            };
        }
        if alt {
            return None;
        }
        return match key.as_str() {
            "h" if !shift => Some(Action::Hide),
            "w" if shift => Some(Action::CloseTab),
            "w" => Some(Action::ClosePane),
            "t" if !shift => Some(Action::NewTab),
            "l" if !shift => Some(Action::NewClaudeTab),
            "d" if shift => Some(Action::SplitDown),
            "d" => Some(Action::SplitRight),
            "]" if shift => Some(Action::NextTab),
            "[" if shift => Some(Action::PreviousTab),
            "]" => Some(Action::NextAgent),
            "[" => Some(Action::PreviousAgent),
            "b" if !shift => Some(Action::ToggleSidebar),
            "y" if !shift => Some(Action::History),
            _ if !shift && key.len() == 1 && matches!(key.as_bytes()[0], b'1'..=b'9') => {
                key.parse().ok().map(Action::SelectTab)
            }
            "left" if !shift => Some(Action::TerminalLineStart),
            "right" if !shift => Some(Action::TerminalLineEnd),
            "backspace" if !shift => Some(Action::TerminalClearLine),
            _ => None,
        };
    }
    if !platform && !control && alt {
        return match key.as_str() {
            "left" => Some(Action::TerminalWordLeft),
            "right" => Some(Action::TerminalWordRight),
            "backspace" => Some(Action::TerminalDeleteWord),
            _ => None,
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Action, resolve};

    #[test]
    fn resolves_herdr_lifecycle_navigation_and_terminal_chords() {
        assert_eq!(
            resolve(true, false, false, false, "w"),
            Some(Action::ClosePane)
        );
        assert_eq!(
            resolve(true, true, false, false, "w"),
            Some(Action::CloseTab)
        );
        assert_eq!(
            resolve(false, false, true, false, "tab"),
            Some(Action::NextTab)
        );
        assert_eq!(
            resolve(true, true, false, false, "]"),
            Some(Action::NextTab)
        );
        assert_eq!(
            resolve(true, false, false, false, "]"),
            Some(Action::NextAgent)
        );
        assert_eq!(
            resolve(true, false, false, false, "y"),
            Some(Action::History)
        );
        assert_eq!(resolve(true, false, false, false, "h"), Some(Action::Hide));
        assert_eq!(
            resolve(true, false, false, false, "b"),
            Some(Action::ToggleSidebar)
        );
        assert_eq!(
            resolve(true, false, false, false, "3"),
            Some(Action::SelectTab(3))
        );
        assert_eq!(
            resolve(false, false, false, true, "left"),
            Some(Action::TerminalWordLeft)
        );
        assert_eq!(
            resolve(true, false, false, true, "right"),
            Some(Action::GoRight)
        );
        assert_eq!(
            resolve(true, false, false, false, "l"),
            Some(Action::NewClaudeTab)
        );
        assert_eq!(
            resolve(true, false, false, true, "h"),
            Some(Action::HideOthers)
        );
        assert_eq!(resolve(true, true, false, true, "right"), None);
        assert_eq!(
            resolve(true, false, false, false, "backspace"),
            Some(Action::TerminalClearLine)
        );
        assert_eq!(resolve(true, false, true, false, "w"), None);
    }
}
