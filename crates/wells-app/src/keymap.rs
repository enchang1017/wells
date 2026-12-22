//! Unified action registry, command palette metadata, and customizable macOS keymap (`F33`, `ADR-0019`).
//!
//! All keyboard shortcuts and command palette actions derive from [`ActionRegistry`]. Users can
//! customize or unbind shortcuts in `~/.config/wells/keymap.json` (or `WELLS_KEYMAP_PATH`),
//! inspect overlapping-context conflicts via [`detect_keymap_conflicts`], reset back to Herdr
//! macOS defaults, and safely fall back to defaults without overwriting malformed config files.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context as _, Result};

mod devtools_actions;
mod git_actions;
mod history_actions;
mod migrate_actions;
mod skills_actions;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Environment variable overriding the default `~/.config/wells/keymap.json` path.
pub const ENV_WELLS_KEYMAP_PATH: &str = "WELLS_KEYMAP_PATH";

/// Current on-disk JSON schema version for `keymap.json`.
pub const KEYMAP_SCHEMA_VERSION: u32 = 1;

/// Execution scope for an action. Used both for shortcut dispatch and conflict detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionContext {
    /// Active across the entire application regardless of focused surface.
    Global,
    /// Active on primary workspace surfaces when no blocking modal is open.
    Workspace,
    /// Active only when a terminal surface is focused and unobstructed.
    Terminal,
    /// Active only inside modal/overlay surfaces (e.g. palette, search, settings).
    Overlay,
}

impl ActionContext {
    /// Human-readable label shown in the Command Palette and Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Workspace => "Workspace",
            Self::Terminal => "Terminal",
            Self::Overlay => "Overlay",
        }
    }

    /// Returns `true` if two contexts can be active simultaneously, meaning identical chords
    /// bound in `self` and `other` conflict with each other.
    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        match (self, other) {
            (Self::Global, _) | (_, Self::Global) => true,
            (Self::Overlay, Self::Overlay) => true,
            (Self::Overlay, _) | (_, Self::Overlay) => false,
            (Self::Workspace | Self::Terminal, Self::Workspace | Self::Terminal) => true,
        }
    }
}

/// Metadata describing an input parameter accepted by a registered action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActionParamSpec {
    pub name: &'static str,
    pub kind: &'static str,
    pub description: &'static str,
    pub required: bool,
}

/// Every built-in desktop action registered in [`ActionRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ShortcutAction {
    OpenSettings,
    Hide,
    HideOthers,
    OpenPalette,
    OpenActionPalette,
    ToggleAgents,
    JumpToNeedsYou,
    ToggleSidebar,
    ToggleHistory,
    ToggleInspector,
    ToggleRadar,
    Refresh,
    NewSpace,
    NewSession,
    NewTab,
    NewClaudeTab,
    SplitRight,
    SplitDown,
    ToggleZoomPane,
    EqualizeSplits,
    GrowSplit,
    ShrinkSplit,
    SwapLeft,
    SwapRight,
    SwapUp,
    SwapDown,
    GoLeft,
    GoRight,
    GoUp,
    GoDown,
    ClosePane,
    CloseTab,
    ReopenClosedTab,
    NextTab,
    PreviousTab,
    SelectTab(usize),
    RenameTab,
    TogglePinTab,
    MoveTabLeft,
    MoveTabRight,
    NextAgent,
    PreviousAgent,
    NextAttentionAgent,
    FindInTerminal,
    ClearTerminal,
    ZoomIn,
    ZoomOut,
    ResetFontSize,
    TerminalLineStart,
    TerminalLineEnd,
    TerminalClearLine,
    TerminalWordLeft,
    TerminalWordRight,
    TerminalDeleteWord,
    LayoutSwitch,
    LayoutDuplicate,
    LayoutReset,
    LayoutTogglePanel,
    LayoutResize,
    LayoutDelete,
    ExtensionInvoke,
    PanelFocus,
    InboxMarkAllRead,
    InboxClear,
    InboxOpenLatest,
    GitOpenInEditor,
    GitShowDiff,
    GitOpenPr,
    GitOpenView,
    GitStage,
    GitUnstage,
    GitDiscard,
    GitCommit,
    GitSwitchBranch,
    GitCreateBranch,
    GitDeleteBranch,
    GitStash,
    GitStashApply,
    GitStashPop,
    GitStashDrop,
    GitFetch,
    GitPull,
    GitPush,
    GitCreatePr,
    GitSelectCommit,
    GitCheckoutCommit,
    GitCreateTag,
    GitDeleteTag,
    GitPushTag,
    GitCherryPick,
    GitRevert,
    GitReset,
    GitUndoCommit,
    GitMerge,
    GitRebase,
    GitRenameBranch,
    GitDeleteRemoteBranch,
    GitPullRebase,
    GitFetchAll,
    GitContinue,
    GitAbort,
    GitSkip,
    GitResolve,
    GitLogScope,
    GitSearch,
    GitShowGraph,
    GitShowChanges,
    IssuesOpen,
    IssuesStart,
    IssuesOpenInBrowser,
    HistoryOpen,
    HistoryImportEnable,
    HistoryForget,
    HistoryResume,
    DevToolsOpen,
    DevToolsRefresh,
    DevToolsEnableSource,
    DevToolsSelect,
    DevToolsLogs,
    DevToolsDescribe,
    DevToolsCancel,
    DevToolsOpenLink,
    DevToolsAddEntry,
    DevToolsRemoveEntry,
    MigrateHerdrPreview,
    MigrateHerdrApply,
    MigrateRollback,
    SkillsOpen,
    SkillsSyncPreview,
    SkillsSync,
    WorkflowOpen,
}

impl ShortcutAction {
    /// Returns `true` for readline-style terminal editing chords that should yield when a
    /// non-terminal text input (e.g. Quick Reply or History Search) has focus.
    #[must_use]
    pub const fn is_terminal_edit(self) -> bool {
        matches!(
            self,
            Self::TerminalLineStart
                | Self::TerminalLineEnd
                | Self::TerminalClearLine
                | Self::TerminalWordLeft
                | Self::TerminalWordRight
                | Self::TerminalDeleteWord
        )
    }
}

/// Canonical keyboard chord representation (`platform` is Command `⌘` on macOS).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyChord {
    pub platform: bool,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

/// Error returned when parsing a shortcut chord string fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChordParseError {
    pub input: String,
    pub message: String,
}

impl fmt::Display for KeyChordParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid shortcut `{}`: {}", self.input, self.message)
    }
}

impl std::error::Error for KeyChordParseError {}

impl KeyChord {
    /// Constructs a normalized [`KeyChord`] from explicit modifiers and a key token.
    pub fn new(
        platform: bool,
        control: bool,
        alt: bool,
        shift: bool,
        key: &str,
    ) -> std::result::Result<Self, KeyChordParseError> {
        let Some(normalized) = normalize_key_token(key) else {
            return Err(KeyChordParseError {
                input: key.to_owned(),
                message: format!("unsupported key `{key}`"),
            });
        };
        Ok(Self {
            platform,
            control,
            alt,
            shift,
            key: normalized,
        })
    }

    /// Converts a GPUI keystroke into a normalized [`KeyChord`], ignoring bare modifier presses.
    #[must_use]
    pub fn from_gpui_keystroke(
        platform: bool,
        control: bool,
        alt: bool,
        shift: bool,
        key: &str,
        key_char: Option<&str>,
    ) -> Option<Self> {
        let raw_key = if key.is_empty() {
            key_char.unwrap_or("")
        } else if key_char == Some(",") && key != "," {
            ","
        } else {
            key
        };
        let normalized = normalize_key_token(raw_key)?;
        Some(Self {
            platform,
            control,
            alt,
            shift,
            key: normalized,
        })
    }

    /// Parses a chord string such as `"cmd+shift+r"`, `"ctrl+alt+left"`, `"opt+backspace"`,
    /// `"cmd+plus"`, `"cmd++"`, or `"⌘⇧D"`.
    pub fn parse(input: &str) -> std::result::Result<Self, KeyChordParseError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(KeyChordParseError {
                input: input.to_owned(),
                message: "empty shortcut string".to_owned(),
            });
        }
        if trimmed.chars().any(char::is_control) {
            return Err(KeyChordParseError {
                input: input.to_owned(),
                message: "control characters are not allowed".to_owned(),
            });
        }

        // Support compact macOS symbol notation like "⌘⇧D" or "⌃⌥←" when no '+' separator is used.
        if !trimmed.contains('+') && trimmed.chars().any(is_mac_modifier_symbol) {
            return parse_symbol_chord(trimmed);
        }

        // Split on '+', preserving trailing '+' when input ends with "++" (e.g. "cmd++").
        let mut tokens: Vec<&str> = Vec::new();
        let mut rest = trimmed;
        while let Some(pos) = rest.find('+') {
            let head = rest[..pos].trim();
            let tail = &rest[pos + 1..];
            if head.is_empty() {
                if tail.is_empty() {
                    tokens.push("+");
                    rest = "";
                    break;
                }
                return Err(KeyChordParseError {
                    input: input.to_owned(),
                    message: "empty token around `+`".to_owned(),
                });
            }
            tokens.push(head);
            if tail == "+" {
                tokens.push("+");
                rest = "";
                break;
            }
            rest = tail;
        }
        let tail = rest.trim();
        if !tail.is_empty() {
            tokens.push(tail);
        } else if trimmed.ends_with('+') && !trimmed.ends_with("++") && trimmed != "+" {
            return Err(KeyChordParseError {
                input: input.to_owned(),
                message: "trailing `+` with no key".to_owned(),
            });
        }

        if tokens.is_empty() {
            return Err(KeyChordParseError {
                input: input.to_owned(),
                message: "missing key".to_owned(),
            });
        }

        let mut platform = false;
        let mut control = false;
        let mut alt = false;
        let mut shift = false;
        let mut key_token: Option<&str> = None;

        for (index, token) in tokens.iter().enumerate() {
            let is_last = index + 1 == tokens.len();
            let lower = token.to_ascii_lowercase();
            let is_modifier = match lower.as_str() {
                "cmd" | "command" | "super" | "meta" | "platform" | "⌘" => {
                    if platform {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `cmd` modifier".to_owned(),
                        });
                    }
                    platform = true;
                    true
                }
                "ctrl" | "control" | "⌃" => {
                    if control {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `ctrl` modifier".to_owned(),
                        });
                    }
                    control = true;
                    true
                }
                "alt" | "opt" | "option" | "⌥" => {
                    if alt {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `alt` modifier".to_owned(),
                        });
                    }
                    alt = true;
                    true
                }
                "shift" | "⇧" => {
                    if shift {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `shift` modifier".to_owned(),
                        });
                    }
                    shift = true;
                    true
                }
                _ => false,
            };

            if is_modifier {
                if is_last {
                    return Err(KeyChordParseError {
                        input: input.to_owned(),
                        message: "shortcut must end with a non-modifier key".to_owned(),
                    });
                }
                continue;
            }

            if !is_last {
                return Err(KeyChordParseError {
                    input: input.to_owned(),
                    message: format!("unknown modifier `{token}`"),
                });
            }
            key_token = Some(token);
        }

        let Some(raw_key) = key_token else {
            return Err(KeyChordParseError {
                input: input.to_owned(),
                message: "missing key".to_owned(),
            });
        };
        let Some(key) = normalize_key_token(raw_key) else {
            return Err(KeyChordParseError {
                input: input.to_owned(),
                message: format!("unsupported key `{raw_key}`"),
            });
        };
        Ok(Self {
            platform,
            control,
            alt,
            shift,
            key,
        })
    }

    /// Formats the chord in canonical config string syntax (e.g. `"cmd+shift+r"`).
    #[must_use]
    pub fn to_config_string(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.platform {
            parts.push("cmd");
        }
        if self.control {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        let key_repr = match self.key.as_str() {
            "+" => "plus",
            other => other,
        };
        parts.push(key_repr);
        parts.join("+")
    }

    /// Formats the chord as a macOS UI shortcut badge (e.g. `"⌘⇧R"`, `"⌃⌥←"`).
    #[must_use]
    pub fn display_badge(&self) -> String {
        let mut out = String::new();
        if self.platform {
            out.push('⌘');
        }
        if self.control {
            out.push('⌃');
        }
        if self.alt {
            out.push('⌥');
        }
        if self.shift {
            out.push('⇧');
        }
        match self.key.as_str() {
            "enter" => out.push('↩'),
            "backspace" => out.push('⌫'),
            "delete" => out.push('⌦'),
            "tab" => out.push('⇥'),
            "escape" => out.push('⎋'),
            "left" => out.push('←'),
            "right" => out.push('→'),
            "up" => out.push('↑'),
            "down" => out.push('↓'),
            "space" => out.push_str("Space"),
            other if other.len() == 1 && other.as_bytes()[0].is_ascii_alphabetic() => {
                out.push((other.as_bytes()[0] as char).to_ascii_uppercase());
            }
            other if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
                out.push_str(&other.to_ascii_uppercase());
            }
            other => out.push_str(other),
        }
        out
    }

    /// Returns `true` if the chord has at least one modifier or is a function key / Escape.
    #[must_use]
    pub fn is_valid_rebind_capture(&self) -> bool {
        self.platform
            || self.control
            || self.alt
            || (self.key.starts_with('f')
                && self.key.len() >= 2
                && self.key[1..].chars().all(|c| c.is_ascii_digit()))
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_badge())
    }
}

fn is_mac_modifier_symbol(ch: char) -> bool {
    matches!(ch, '⌘' | '⌃' | '⌥' | '⇧')
}

fn parse_symbol_chord(input: &str) -> std::result::Result<KeyChord, KeyChordParseError> {
    let mut platform = false;
    let mut control = false;
    let mut alt = false;
    let mut shift = false;
    let mut key_rest = String::new();
    let mut reading_key = false;

    for ch in input.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if !reading_key {
            match ch {
                '⌘' => {
                    if platform {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `⌘` modifier".to_owned(),
                        });
                    }
                    platform = true;
                    continue;
                }
                '⌃' => {
                    if control {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `⌃` modifier".to_owned(),
                        });
                    }
                    control = true;
                    continue;
                }
                '⌥' => {
                    if alt {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `⌥` modifier".to_owned(),
                        });
                    }
                    alt = true;
                    continue;
                }
                '⇧' => {
                    if shift {
                        return Err(KeyChordParseError {
                            input: input.to_owned(),
                            message: "duplicate `⇧` modifier".to_owned(),
                        });
                    }
                    shift = true;
                    continue;
                }
                _ => {
                    reading_key = true;
                }
            }
        }
        key_rest.push(ch);
    }

    if key_rest.is_empty() {
        return Err(KeyChordParseError {
            input: input.to_owned(),
            message: "missing key after modifier symbols".to_owned(),
        });
    }
    let Some(key) = normalize_key_token(&key_rest) else {
        return Err(KeyChordParseError {
            input: input.to_owned(),
            message: format!("unsupported key `{key_rest}`"),
        });
    };
    Ok(KeyChord {
        platform,
        control,
        alt,
        shift,
        key,
    })
}

fn normalize_key_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        // Reject bare modifiers as keys.
        "cmd" | "command" | "super" | "meta" | "platform" | "ctrl" | "control" | "alt" | "opt"
        | "option" | "shift" | "capslock" | "fn" => None,
        "enter" | "return" | "cr" | "↩" => Some("enter".to_owned()),
        "escape" | "esc" | "⎋" => Some("escape".to_owned()),
        "tab" | "⇥" => Some("tab".to_owned()),
        "space" | "spacebar" => Some("space".to_owned()),
        "backspace" | "bs" | "⌫" => Some("backspace".to_owned()),
        "delete" | "del" | "⌦" => Some("delete".to_owned()),
        "left" | "arrowleft" | "←" => Some("left".to_owned()),
        "right" | "arrowright" | "→" => Some("right".to_owned()),
        "up" | "arrowup" | "↑" => Some("up".to_owned()),
        "down" | "arrowdown" | "↓" => Some("down".to_owned()),
        "plus" => Some("+".to_owned()),
        "minus" => Some("-".to_owned()),
        "equal" | "equals" => Some("=".to_owned()),
        "comma" => Some(",".to_owned()),
        "period" | "dot" => Some(".".to_owned()),
        "slash" => Some("/".to_owned()),
        "backslash" => Some("\\".to_owned()),
        "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12" => {
            Some(lower)
        }
        other if other.len() == 1 && other.as_bytes()[0].is_ascii_graphic() => {
            Some(other.to_owned())
        }
        _ => None,
    }
}

/// Canonical metadata entry for a single registered desktop action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionSpec {
    pub id: &'static str,
    pub action: ShortcutAction,
    pub title: &'static str,
    pub description: &'static str,
    pub context: ActionContext,
    pub params: &'static [ActionParamSpec],
    pub default_chord: Option<KeyChord>,
    pub default_aliases: Vec<KeyChord>,
}

impl ActionSpec {
    /// Formats parameter hints for UI display (e.g. `"query?: string"`).
    #[must_use]
    pub fn params_summary(&self) -> Option<String> {
        if self.params.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .params
            .iter()
            .map(|param| {
                let opt = if param.required { "" } else { "?" };
                format!("{}{}: {}", param.name, opt, param.kind)
            })
            .collect();
        Some(parts.join(", "))
    }
}

const NO_PARAMS: &[ActionParamSpec] = &[];
const PARAM_SPACE_NAME: &[ActionParamSpec] = &[ActionParamSpec {
    name: "name",
    kind: "string",
    description: "Name of the new project space",
    required: true,
}];
const PARAM_SESSION_CWD: &[ActionParamSpec] = &[ActionParamSpec {
    name: "cwd",
    kind: "path",
    description: "Working directory for the new session",
    required: false,
}];
const PARAM_TAB_TITLE: &[ActionParamSpec] = &[ActionParamSpec {
    name: "title",
    kind: "string",
    description: "Custom title for the active tab",
    required: false,
}];
const PARAM_TAB_INDEX: &[ActionParamSpec] = &[ActionParamSpec {
    name: "index",
    kind: "1..9",
    description: "1-based tab position in the active space",
    required: true,
}];
const PARAM_SEARCH_QUERY: &[ActionParamSpec] = &[ActionParamSpec {
    name: "query",
    kind: "string",
    description: "Text query to search in terminal scrollback",
    required: false,
}];

const PARAM_LAYOUT_SWITCH: &[ActionParamSpec] = &[ActionParamSpec {
    name: "name",
    kind: "string",
    description: "Layout to apply (omit to cycle to the next layout)",
    required: false,
}];
const PARAM_LAYOUT_DUPLICATE: &[ActionParamSpec] = &[ActionParamSpec {
    name: "name",
    kind: "string",
    description: "Name for the new user layout (default: \"<active> Copy\")",
    required: false,
}];
const PARAM_LAYOUT_DELETE: &[ActionParamSpec] = &[ActionParamSpec {
    name: "name",
    kind: "string",
    description: "User layout to delete",
    required: true,
}];
const PARAM_EXTENSION_INVOKE: &[ActionParamSpec] = &[
    ActionParamSpec {
        name: "extension",
        kind: "string",
        description: "Extension name (folder under the extensions directory)",
        required: true,
    },
    ActionParamSpec {
        name: "action",
        kind: "string",
        description: "Action id declared in the extension manifest",
        required: true,
    },
    ActionParamSpec {
        name: "panel",
        kind: "string",
        description: "Panel id passed to the extension with the invocation",
        required: false,
    },
];
const PARAM_GIT_OPEN_IN_EDITOR: &[ActionParamSpec] = &[ActionParamSpec {
    name: "path",
    kind: "path",
    description: "Folder or file to open instead of the focused session's working directory",
    required: false,
}];
const PARAM_GIT_SHOW_DIFF: &[ActionParamSpec] = &[ActionParamSpec {
    name: "file",
    kind: "string",
    description: "Changed file (relative to the repository) whose diff to show",
    required: false,
}];
const PARAM_ISSUES_OPEN: &[ActionParamSpec] = &[ActionParamSpec {
    name: "query",
    kind: "string",
    description: "Search text or issue key; empty lists your open issues",
    required: false,
}];
const PARAM_ISSUES_START: &[ActionParamSpec] = &[ActionParamSpec {
    name: "key",
    kind: "string",
    description: "Jira issue key such as AB-12",
    required: true,
}];
const PARAM_ISSUES_BROWSER: &[ActionParamSpec] = &[ActionParamSpec {
    name: "key",
    kind: "string",
    description: "Issue key; defaults to the focused folder's branch or the picked issue",
    required: false,
}];
const PARAM_PANEL_FOCUS: &[ActionParamSpec] = &[ActionParamSpec {
    name: "panel",
    kind: "string",
    description: "Panel id to show, expand and reveal (e.g. inbox, output, devtools)",
    required: true,
}];
const PARAM_LAYOUT_TOGGLE_PANEL: &[ActionParamSpec] = &[
    ActionParamSpec {
        name: "panel",
        kind: "string",
        description: "Panel id (teams, inspector, quick_reply, spaces, agents, output, inbox, devtools or ext:<name>.<panel>)",
        required: true,
    },
    ActionParamSpec {
        name: "dock",
        kind: "dock",
        description: "Dock to show or move the panel in (left, right, bottom)",
        required: false,
    },
];
const PARAM_LAYOUT_RESIZE: &[ActionParamSpec] = &[
    ActionParamSpec {
        name: "dock",
        kind: "dock",
        description: "Dock to resize (left, right, bottom)",
        required: true,
    },
    ActionParamSpec {
        name: "size",
        kind: "px",
        description: "Width (left/right) or height (bottom) in logical pixels",
        required: true,
    },
];

struct RawActionSpec {
    id: &'static str,
    action: ShortcutAction,
    title: &'static str,
    description: &'static str,
    context: ActionContext,
    params: &'static [ActionParamSpec],
    default_chord: Option<&'static str>,
    default_aliases: &'static [&'static str],
}

const RAW_ACTION_SPECS: &[RawActionSpec] = &[
    RawActionSpec {
        id: "app.settings",
        action: ShortcutAction::OpenSettings,
        title: "Open Settings",
        description: "Configure workspace preferences and custom keyboard shortcuts",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+,"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "palette.go_to",
        action: ShortcutAction::OpenPalette,
        title: "Quick Go To",
        description: "Jump to a Space, Team, tab, running Agent, or tool",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+p"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "palette.actions",
        action: ShortcutAction::OpenActionPalette,
        title: "Command Palette",
        description: "Search and run any registered workspace action",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+p"),
        default_aliases: &["cmd+/", "cmd+?", "cmd+shift+/"],
    },
    RawActionSpec {
        id: "space.new",
        action: ShortcutAction::NewSpace,
        title: "New Space",
        description: "Create a project space",
        context: ActionContext::Workspace,
        params: PARAM_SPACE_NAME,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "session.new",
        action: ShortcutAction::NewSession,
        title: "New Session",
        description: "Launch a terminal session",
        context: ActionContext::Global,
        params: PARAM_SESSION_CWD,
        default_chord: Some("cmd+n"),
        default_aliases: &["cmd+o"],
    },
    RawActionSpec {
        id: "tab.new",
        action: ShortcutAction::NewTab,
        title: "New Tab",
        description: "Open an empty terminal tab",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+t"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.new_claude",
        action: ShortcutAction::NewClaudeTab,
        title: "New Claude Tab",
        description: "Open a terminal tab running Claude Code",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+l"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.split_right",
        action: ShortcutAction::SplitRight,
        title: "Split Right",
        description: "Open a terminal beside the current pane",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+d"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.split_down",
        action: ShortcutAction::SplitDown,
        title: "Split Down",
        description: "Open a terminal below the current pane",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+d"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.toggle_zoom",
        action: ShortcutAction::ToggleZoomPane,
        title: "Zoom Pane",
        description: "Temporarily zoom focused split pane to full viewport",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+enter"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.equalize_splits",
        action: ShortcutAction::EqualizeSplits,
        title: "Equalize Splits",
        description: "Reset all split ratios in active tab to 50/50",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+="),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.grow_split",
        action: ShortcutAction::GrowSplit,
        title: "Grow Focused Split",
        description: "Increase focused split pane ratio",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+]"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.shrink_split",
        action: ShortcutAction::ShrinkSplit,
        title: "Shrink Focused Split",
        description: "Decrease focused split pane ratio",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+["),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.swap_left",
        action: ShortcutAction::SwapLeft,
        title: "Swap Pane Left",
        description: "Swap focused pane with neighbor to the left",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("ctrl+alt+left"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.swap_right",
        action: ShortcutAction::SwapRight,
        title: "Swap Pane Right",
        description: "Swap focused pane with neighbor to the right",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("ctrl+alt+right"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.swap_up",
        action: ShortcutAction::SwapUp,
        title: "Swap Pane Up",
        description: "Swap focused pane with neighbor above",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("ctrl+alt+up"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.swap_down",
        action: ShortcutAction::SwapDown,
        title: "Swap Pane Down",
        description: "Swap focused pane with neighbor below",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("ctrl+alt+down"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.focus_left",
        action: ShortcutAction::GoLeft,
        title: "Focus Pane Left",
        description: "Move keyboard focus to the pane on the left",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+left"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.focus_right",
        action: ShortcutAction::GoRight,
        title: "Focus Pane Right",
        description: "Move keyboard focus to the pane on the right",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+right"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.focus_up",
        action: ShortcutAction::GoUp,
        title: "Focus Pane Up",
        description: "Move keyboard focus to the pane above",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+up"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.focus_down",
        action: ShortcutAction::GoDown,
        title: "Focus Pane Down",
        description: "Move keyboard focus to the pane below",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+down"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.rename",
        action: ShortcutAction::RenameTab,
        title: "Rename Tab",
        description: "Set or clear custom title for active tab",
        context: ActionContext::Workspace,
        params: PARAM_TAB_TITLE,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.toggle_pin",
        action: ShortcutAction::TogglePinTab,
        title: "Toggle Pin Tab",
        description: "Pin active tab to front and protect from accidental close",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.move_left",
        action: ShortcutAction::MoveTabLeft,
        title: "Move Tab Left",
        description: "Reorder active tab one slot to the left",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.move_right",
        action: ShortcutAction::MoveTabRight,
        title: "Move Tab Right",
        description: "Reorder active tab one slot to the right",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "pane.close",
        action: ShortcutAction::ClosePane,
        title: "Close Pane",
        description: "Terminate the focused pane's session and close the pane",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+w"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.close",
        action: ShortcutAction::CloseTab,
        title: "Close Tab",
        description: "Terminate every session in the active tab and close it",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+w"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.reopen_closed",
        action: ShortcutAction::ReopenClosedTab,
        title: "Reopen Closed Tab",
        description: "Reopen the most recently closed tab: reattach running work, resume ended agents",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+t"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "panel.inspector",
        action: ShortcutAction::ToggleInspector,
        title: "Toggle Inspector",
        description: "Show or hide session details",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+i"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "panel.radar",
        action: ShortcutAction::ToggleRadar,
        title: "Toggle Radar",
        description: "Show or fold the Radar: teams, running agents and who needs you",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+r"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "panel.history",
        action: ShortcutAction::ToggleHistory,
        title: "Open History",
        description: "Search sessions and revive teams",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+y"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "panel.agents",
        action: ShortcutAction::ToggleAgents,
        title: "Open Agents",
        description: "Browse agents and Needs You",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+a"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "agent.jump_needs_you",
        action: ShortcutAction::JumpToNeedsYou,
        title: "Jump to Oldest Needs You",
        description: "Focus the agent waiting longest",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+u"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "workspace.toggle_sidebar",
        action: ShortcutAction::ToggleSidebar,
        title: "Toggle Sidebar",
        description: "Show or hide workspace navigation",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+b"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.next",
        action: ShortcutAction::NextTab,
        title: "Next Tab",
        description: "Focus the next workspace tab",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+]"),
        default_aliases: &["ctrl+tab"],
    },
    RawActionSpec {
        id: "tab.previous",
        action: ShortcutAction::PreviousTab,
        title: "Previous Tab",
        description: "Focus the previous workspace tab",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+shift+["),
        default_aliases: &["ctrl+shift+tab"],
    },
    RawActionSpec {
        id: "agent.next",
        action: ShortcutAction::NextAgent,
        title: "Next Agent",
        description: "Focus the next agent across Spaces (including subagents)",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+]"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "agent.previous",
        action: ShortcutAction::PreviousAgent,
        title: "Previous Agent",
        description: "Focus the previous agent across Spaces (including subagents)",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+["),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "agent.next_attention",
        action: ShortcutAction::NextAttentionAgent,
        title: "Next Attention / Unread Agent",
        description: "Jump to the next Needs Reply or unread background-completed agent across Spaces",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+j"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.find",
        action: ShortcutAction::FindInTerminal,
        title: "Find in Terminal",
        description: "Search scrollback and output in focused pane",
        context: ActionContext::Terminal,
        params: PARAM_SEARCH_QUERY,
        default_chord: Some("cmd+shift+f"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.clear",
        action: ShortcutAction::ClearTerminal,
        title: "Clear Terminal",
        description: "Clear screen and scrollback in focused pane",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+k"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.zoom_in",
        action: ShortcutAction::ZoomIn,
        title: "Zoom In",
        description: "Increase terminal font size",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+="),
        default_aliases: &["cmd+shift+=", "cmd+plus"],
    },
    RawActionSpec {
        id: "terminal.zoom_out",
        action: ShortcutAction::ZoomOut,
        title: "Zoom Out",
        description: "Decrease terminal font size",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+-"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.reset_font_size",
        action: ShortcutAction::ResetFontSize,
        title: "Reset Font Size",
        description: "Reset terminal font size to default",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: Some("cmd+0"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "workspace.refresh",
        action: ShortcutAction::Refresh,
        title: "Refresh Sessions",
        description: "Reload sessions and team history",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+r"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_1",
        action: ShortcutAction::SelectTab(1),
        title: "Select Tab 1",
        description: "Focus workspace tab 1",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+1"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_2",
        action: ShortcutAction::SelectTab(2),
        title: "Select Tab 2",
        description: "Focus workspace tab 2",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+2"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_3",
        action: ShortcutAction::SelectTab(3),
        title: "Select Tab 3",
        description: "Focus workspace tab 3",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+3"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_4",
        action: ShortcutAction::SelectTab(4),
        title: "Select Tab 4",
        description: "Focus workspace tab 4",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+4"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_5",
        action: ShortcutAction::SelectTab(5),
        title: "Select Tab 5",
        description: "Focus workspace tab 5",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+5"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_6",
        action: ShortcutAction::SelectTab(6),
        title: "Select Tab 6",
        description: "Focus workspace tab 6",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+6"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_7",
        action: ShortcutAction::SelectTab(7),
        title: "Select Tab 7",
        description: "Focus workspace tab 7",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+7"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_8",
        action: ShortcutAction::SelectTab(8),
        title: "Select Tab 8",
        description: "Focus workspace tab 8",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+8"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "tab.select_9",
        action: ShortcutAction::SelectTab(9),
        title: "Select Tab 9",
        description: "Focus workspace tab 9",
        context: ActionContext::Workspace,
        params: PARAM_TAB_INDEX,
        default_chord: Some("cmd+9"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.line_start",
        action: ShortcutAction::TerminalLineStart,
        title: "Move to Line Start",
        description: "Send Ctrl+A to move terminal cursor to start of line",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+left"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.line_end",
        action: ShortcutAction::TerminalLineEnd,
        title: "Move to Line End",
        description: "Send Ctrl+E to move terminal cursor to end of line",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+right"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.clear_line",
        action: ShortcutAction::TerminalClearLine,
        title: "Clear Input Line",
        description: "Send Ctrl+U to clear current terminal input line",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("cmd+backspace"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.word_left",
        action: ShortcutAction::TerminalWordLeft,
        title: "Move Word Left",
        description: "Send Alt+B to jump one word backward in terminal",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("alt+left"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.word_right",
        action: ShortcutAction::TerminalWordRight,
        title: "Move Word Right",
        description: "Send Alt+F to jump one word forward in terminal",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("alt+right"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "terminal.delete_word",
        action: ShortcutAction::TerminalDeleteWord,
        title: "Delete Word Backward",
        description: "Send Ctrl+W to delete previous word in terminal",
        context: ActionContext::Terminal,
        params: NO_PARAMS,
        default_chord: Some("alt+backspace"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "layout.switch",
        action: ShortcutAction::LayoutSwitch,
        title: "Switch Layout",
        description: "Apply a built-in or saved layout, or cycle to the next one",
        context: ActionContext::Workspace,
        params: PARAM_LAYOUT_SWITCH,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "layout.duplicate",
        action: ShortcutAction::LayoutDuplicate,
        title: "Duplicate Layout",
        description: "Save the active layout as an independent user copy",
        context: ActionContext::Workspace,
        params: PARAM_LAYOUT_DUPLICATE,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "layout.reset",
        action: ShortcutAction::LayoutReset,
        title: "Reset Layout",
        description: "Restore the active layout to its built-in origin",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "layout.toggle_panel",
        action: ShortcutAction::LayoutTogglePanel,
        title: "Toggle Layout Panel",
        description: "Show or hide a panel in the active layout",
        context: ActionContext::Workspace,
        params: PARAM_LAYOUT_TOGGLE_PANEL,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "layout.resize",
        action: ShortcutAction::LayoutResize,
        title: "Resize Layout Dock",
        description: "Set the width or height of a dock in the active layout",
        context: ActionContext::Workspace,
        params: PARAM_LAYOUT_RESIZE,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "layout.delete",
        action: ShortcutAction::LayoutDelete,
        title: "Delete Layout",
        description: "Delete a user layout file",
        context: ActionContext::Workspace,
        params: PARAM_LAYOUT_DELETE,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "extension.invoke",
        action: ShortcutAction::ExtensionInvoke,
        title: "Invoke Extension Action",
        description: "Send an action to a running, approved extension",
        context: ActionContext::Workspace,
        params: PARAM_EXTENSION_INVOKE,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "panel.focus",
        action: ShortcutAction::PanelFocus,
        title: "Focus Panel",
        description: "Show a panel in the active layout, reveal its dock and expand it",
        context: ActionContext::Workspace,
        params: PARAM_PANEL_FOCUS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "inbox.mark_all_read",
        action: ShortcutAction::InboxMarkAllRead,
        title: "Mark All Notifications Read",
        description: "Mark every notification in the inbox as read",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "inbox.clear",
        action: ShortcutAction::InboxClear,
        title: "Clear Notifications",
        description: "Remove every notification from the inbox",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "inbox.open_latest",
        action: ShortcutAction::InboxOpenLatest,
        title: "Open Latest Notification",
        description: "Mark the newest unread notification read and jump to its source",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "git.open_in_editor",
        action: ShortcutAction::GitOpenInEditor,
        title: "Open in Editor",
        description: "Open the working directory in code, cursor or zed (Finder otherwise) and show its changes",
        context: ActionContext::Workspace,
        params: PARAM_GIT_OPEN_IN_EDITOR,
        default_chord: Some("cmd+shift+e"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "git.show_diff",
        action: ShortcutAction::GitShowDiff,
        title: "Show Git Changes",
        description: "Open Git in Changes mode and, with a file, its diff",
        context: ActionContext::Workspace,
        params: PARAM_GIT_SHOW_DIFF,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "git.open_pr",
        action: ShortcutAction::GitOpenPr,
        title: "Open Pull Request",
        description: "Open the current branch's pull or merge request in the browser (read-only)",
        context: ActionContext::Workspace,
        params: NO_PARAMS,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "issues.open",
        action: ShortcutAction::IssuesOpen,
        title: "Open Issues",
        description: "Search Jira issues assigned to you, view one and start work on it",
        context: ActionContext::Workspace,
        params: PARAM_ISSUES_OPEN,
        default_chord: Some("cmd+shift+j"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "issues.start",
        action: ShortcutAction::IssuesStart,
        title: "Start Issue",
        description: "Create a <KEY>-<slug> worktree and start an agent with the issue as its first message",
        context: ActionContext::Workspace,
        params: PARAM_ISSUES_START,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "issues.open_in_browser",
        action: ShortcutAction::IssuesOpenInBrowser,
        title: "Open Issue in Browser",
        description: "Open the linked Jira issue in the browser (read-only)",
        context: ActionContext::Workspace,
        params: PARAM_ISSUES_BROWSER,
        default_chord: None,
        default_aliases: &[],
    },
    RawActionSpec {
        id: "app.hide",
        action: ShortcutAction::Hide,
        title: "Hide Wells",
        description: "Hide the Wells application window",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+h"),
        default_aliases: &[],
    },
    RawActionSpec {
        id: "app.hide_others",
        action: ShortcutAction::HideOthers,
        title: "Hide Other Apps",
        description: "Hide all other macOS application windows",
        context: ActionContext::Global,
        params: NO_PARAMS,
        default_chord: Some("cmd+alt+h"),
        default_aliases: &[],
    },
];

/// Centralized, data-driven registry of every desktop action, its context, parameters, and
/// default macOS bindings.
pub struct ActionRegistry;

impl ActionRegistry {
    /// Returns every registered action specification in canonical display order.
    #[must_use]
    pub fn all() -> &'static [ActionSpec] {
        static SPECS: OnceLock<Vec<ActionSpec>> = OnceLock::new();
        SPECS
            .get_or_init(|| {
                RAW_ACTION_SPECS
                    .iter()
                    .chain(git_actions::GIT_ACTION_SPECS)
                    .chain(history_actions::HISTORY_ACTION_SPECS)
                    .chain(devtools_actions::DEVTOOLS_ACTION_SPECS)
                    .chain(migrate_actions::MIGRATE_ACTION_SPECS)
                    .chain(skills_actions::SKILLS_ACTION_SPECS)
                    .map(|raw| ActionSpec {
                        id: raw.id,
                        action: raw.action,
                        title: raw.title,
                        description: raw.description,
                        context: raw.context,
                        params: raw.params,
                        default_chord: raw.default_chord.map(|s| {
                            KeyChord::parse(s).expect("built-in default_chord must parse")
                        }),
                        default_aliases: raw
                            .default_aliases
                            .iter()
                            .map(|s| KeyChord::parse(s).expect("built-in default_alias must parse"))
                            .collect(),
                    })
                    .collect()
            })
            .as_slice()
    }

    /// Looks up an action specification by stable ID (e.g. `"pane.split_right"`).
    #[must_use]
    pub fn by_id(id: &str) -> Option<&'static ActionSpec> {
        Self::all().iter().find(|spec| spec.id == id)
    }

    /// Looks up the action specification for a [`ShortcutAction`] variant.
    #[must_use]
    pub fn by_action(action: ShortcutAction) -> Option<&'static ActionSpec> {
        Self::all().iter().find(|spec| spec.action == action)
    }

    /// Searches registered actions across ID, title, description, context, parameter metadata,
    /// and effective keyboard shortcut (both macOS badge and config notation).
    #[must_use]
    pub fn search(keymap: &EffectiveKeymap, query: &str) -> Vec<&'static ActionSpec> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect();
        Self::all()
            .iter()
            .filter(|spec| action_matches_terms(spec, keymap, &terms, spec.title, spec.description))
            .collect()
    }
}

/// Pure helper checking whether an action matches all whitespace-separated search terms across
/// its ID, dynamic title/description, context, parameter hints, and live effective chords.
#[must_use]
pub fn action_matches_terms(
    spec: &ActionSpec,
    keymap: &EffectiveKeymap,
    terms: &[String],
    effective_title: &str,
    effective_description: &str,
) -> bool {
    if terms.is_empty() {
        return true;
    }
    let mut haystack = format!(
        "{} {} {} {} {} {}",
        spec.id,
        spec.title,
        effective_title,
        spec.description,
        effective_description,
        spec.context.label()
    );
    for param in spec.params {
        haystack.push(' ');
        haystack.push_str(param.name);
        haystack.push(' ');
        haystack.push_str(param.kind);
        haystack.push(' ');
        haystack.push_str(param.description);
    }
    for chord in keymap.effective_chords(spec.id) {
        haystack.push(' ');
        haystack.push_str(&chord.display_badge());
        haystack.push(' ');
        haystack.push_str(&chord.to_config_string());
    }
    let haystack_lower = haystack.to_lowercase();
    terms.iter().all(|term| haystack_lower.contains(term))
}

/// One action participating in a shortcut conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictingAction {
    pub id: &'static str,
    pub title: &'static str,
    pub context: ActionContext,
}

/// A chord bound to two or more actions whose [`ActionContext`]s overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapConflict {
    pub chord: KeyChord,
    pub actions: Vec<ConflictingAction>,
}

/// Non-fatal diagnostic reported when loading `keymap.json` fails partially or completely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapLoadWarning {
    pub path: PathBuf,
    pub summary: String,
    pub details: Vec<String>,
    pub fell_back_to_defaults: bool,
}

/// Result of loading a keymap config file. Always returns a valid [`EffectiveKeymap`].
#[derive(Debug, Clone)]
pub struct KeymapLoadReport {
    pub keymap: EffectiveKeymap,
    pub warning: Option<KeymapLoadWarning>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KeymapDiskFile {
    version: u32,
    bindings: BTreeMap<String, Option<String>>,
}

/// Effective keyboard bindings combining [`ActionRegistry`] defaults with validated user overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectiveKeymap {
    /// Sparse map of `action_id -> Option<KeyChord>`.
    /// Absent entries inherit their built-in defaults; `Some(chord)` overrides to `[chord]`;
    /// `None` explicitly unbinds the action.
    overrides: BTreeMap<String, Option<KeyChord>>,
}

impl EffectiveKeymap {
    /// Creates an [`EffectiveKeymap`] with pure built-in Herdr macOS defaults.
    #[must_use]
    pub fn defaults() -> Self {
        Self::default()
    }

    /// Returns the sparse map of user overrides.
    #[must_use]
    pub fn overrides(&self) -> &BTreeMap<String, Option<KeyChord>> {
        &self.overrides
    }

    /// Returns `true` if any custom binding or unbind override is active.
    #[must_use]
    pub fn has_overrides(&self) -> bool {
        !self.overrides.is_empty()
    }

    /// Returns `true` if `action_id` has a user override active.
    #[must_use]
    pub fn is_customized(&self, action_id: &str) -> bool {
        self.overrides.contains_key(action_id)
    }

    /// Returns the primary effective chord for `action_id`, if bound.
    #[must_use]
    pub fn primary_chord(&self, action_id: &str) -> Option<KeyChord> {
        if let Some(override_chord) = self.overrides.get(action_id) {
            return override_chord.clone();
        }
        ActionRegistry::by_id(action_id).and_then(|spec| spec.default_chord.clone())
    }

    /// Returns the primary effective chord for a [`ShortcutAction`], if bound.
    #[must_use]
    pub fn primary_chord_for_action(&self, action: ShortcutAction) -> Option<KeyChord> {
        ActionRegistry::by_action(action).and_then(|spec| self.primary_chord(spec.id))
    }

    /// Returns the macOS UI badge (e.g. `"⌘D"`) for `action`, if currently bound.
    #[must_use]
    pub fn badge_for_action(&self, action: ShortcutAction) -> Option<String> {
        self.primary_chord_for_action(action)
            .map(|chord| chord.display_badge())
    }

    /// Returns all active chords bound to `action_id` (primary + default aliases when not
    /// overridden, single custom chord when overridden, or empty when unbound).
    #[must_use]
    pub fn effective_chords(&self, action_id: &str) -> Vec<KeyChord> {
        if let Some(override_chord) = self.overrides.get(action_id) {
            return override_chord.iter().cloned().collect();
        }
        let Some(spec) = ActionRegistry::by_id(action_id) else {
            return Vec::new();
        };
        let mut chords = Vec::with_capacity(1 + spec.default_aliases.len());
        if let Some(primary) = &spec.default_chord {
            chords.push(primary.clone());
        }
        chords.extend(spec.default_aliases.iter().cloned());
        chords
    }

    /// Sets or unbinds (`None`) the shortcut for `action_id`.
    ///
    /// Restores the action to default inheritance if `chord` equals `spec.default_chord`.
    pub fn set_binding(
        &mut self,
        action_id: &str,
        chord: Option<KeyChord>,
    ) -> std::result::Result<(), String> {
        let Some(spec) = ActionRegistry::by_id(action_id) else {
            return Err(format!("unknown action id `{action_id}`"));
        };
        if chord == spec.default_chord {
            self.overrides.remove(action_id);
        } else {
            self.overrides.insert(action_id.to_owned(), chord);
        }
        Ok(())
    }

    /// Resets a single action back to its built-in default binding.
    pub fn reset_action(&mut self, action_id: &str) -> bool {
        self.overrides.remove(action_id).is_some()
    }

    /// Clears every custom binding override, restoring all defaults.
    pub fn reset_to_defaults(&mut self) {
        self.overrides.clear();
    }

    /// Returns all overlapping-context shortcut conflicts currently present.
    #[must_use]
    pub fn conflicts(&self) -> Vec<KeymapConflict> {
        detect_keymap_conflicts(self)
    }

    /// Returns the set of action IDs currently participating in at least one conflict.
    #[must_use]
    pub fn conflicting_action_ids(&self) -> BTreeSet<&'static str> {
        self.conflicts()
            .into_iter()
            .flat_map(|conflict| conflict.actions.into_iter().map(|a| a.id))
            .collect()
    }

    /// Resolves `chord` against `allowed_contexts` in priority order (first context wins).
    /// Within a given context, explicitly customized bindings take precedence over defaults so
    /// live rebinds take effect immediately even if a conflict warning is active.
    #[must_use]
    pub fn resolve_chord(
        &self,
        chord: &KeyChord,
        allowed_contexts: &[ActionContext],
    ) -> Option<ShortcutAction> {
        for &context in allowed_contexts {
            // 1. User-customized actions in this context take priority.
            for spec in ActionRegistry::all() {
                if spec.context != context || !self.overrides.contains_key(spec.id) {
                    continue;
                }
                if self.effective_chords(spec.id).iter().any(|c| c == chord) {
                    return Some(spec.action);
                }
            }
            // 2. Built-in defaults in this context.
            for spec in ActionRegistry::all() {
                if spec.context != context || self.overrides.contains_key(spec.id) {
                    continue;
                }
                if self.effective_chords(spec.id).iter().any(|c| c == chord) {
                    return Some(spec.action);
                }
            }
        }
        None
    }

    /// Resolves raw modifier flags + key string across `[Terminal, Workspace, Global]`.
    #[must_use]
    pub fn resolve(
        &self,
        platform: bool,
        shift: bool,
        control: bool,
        alt: bool,
        key: &str,
    ) -> Option<ShortcutAction> {
        let chord = KeyChord::from_gpui_keystroke(platform, control, alt, shift, key, None)?;
        self.resolve_chord(
            &chord,
            &[
                ActionContext::Terminal,
                ActionContext::Workspace,
                ActionContext::Global,
            ],
        )
    }

    /// Loads custom bindings from `path`.
    ///
    /// Never modifies or overwrites `path` on parse/validation errors; instead falls back to safe
    /// defaults and attaches a [`KeymapLoadWarning`].
    #[must_use]
    pub fn load_from_path(path: &Path) -> KeymapLoadReport {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self::load_from_str(&raw, path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => KeymapLoadReport {
                keymap: Self::defaults(),
                warning: None,
            },
            Err(err) => KeymapLoadReport {
                keymap: Self::defaults(),
                warning: Some(KeymapLoadWarning {
                    path: path.to_path_buf(),
                    summary: "Could not read keymap.json; using default shortcuts.".to_owned(),
                    details: vec![err.to_string()],
                    fell_back_to_defaults: true,
                }),
            },
        }
    }

    /// Parses a `keymap.json` payload, returning valid overrides plus non-fatal warnings for any
    /// invalid entries or full-file fallback when the document is malformed.
    #[must_use]
    pub fn load_from_str(raw: &str, path: &Path) -> KeymapLoadReport {
        let parsed: Value = match serde_json::from_str(raw) {
            Ok(value) => value,
            Err(err) => {
                return KeymapLoadReport {
                    keymap: Self::defaults(),
                    warning: Some(KeymapLoadWarning {
                        path: path.to_path_buf(),
                        summary: "Invalid JSON in keymap.json; fell back to defaults (file left untouched).".to_owned(),
                        details: vec![err.to_string()],
                        fell_back_to_defaults: true,
                    }),
                };
            }
        };

        let Some(root) = parsed.as_object() else {
            return KeymapLoadReport {
                keymap: Self::defaults(),
                warning: Some(KeymapLoadWarning {
                    path: path.to_path_buf(),
                    summary: "keymap.json root must be a JSON object; fell back to defaults (file left untouched).".to_owned(),
                    details: vec!["expected top-level JSON object".to_owned()],
                    fell_back_to_defaults: true,
                }),
            };
        };

        if let Some(version_val) = root.get("version") {
            let valid_version = version_val
                .as_u64()
                .is_some_and(|v| v == u64::from(KEYMAP_SCHEMA_VERSION));
            if !valid_version {
                return KeymapLoadReport {
                    keymap: Self::defaults(),
                    warning: Some(KeymapLoadWarning {
                        path: path.to_path_buf(),
                        summary: format!(
                            "Unsupported keymap.json version {version_val}; fell back to defaults (file left untouched)."
                        ),
                        details: vec![format!("expected version {KEYMAP_SCHEMA_VERSION}")],
                        fell_back_to_defaults: true,
                    }),
                };
            }
        }

        // Accept both `{ "version": 1, "bindings": { ... } }` and flat `{ "action.id": "cmd+..." }`.
        let entries: Vec<(&String, &Value)> = if let Some(bindings_val) = root.get("bindings") {
            let Some(bindings_obj) = bindings_val.as_object() else {
                return KeymapLoadReport {
                    keymap: Self::defaults(),
                    warning: Some(KeymapLoadWarning {
                        path: path.to_path_buf(),
                        summary: "keymap.json `bindings` must be an object; fell back to defaults (file left untouched).".to_owned(),
                        details: vec!["expected `bindings` to be a JSON object".to_owned()],
                        fell_back_to_defaults: true,
                    }),
                };
            };
            bindings_obj.iter().collect()
        } else {
            root.iter()
                .filter(|(key, _)| key.as_str() != "version")
                .collect()
        };

        let mut keymap = Self::defaults();
        let mut details = Vec::new();
        let mut applied_count = 0usize;

        for (action_id, value) in entries {
            if ActionRegistry::by_id(action_id).is_none() {
                details.push(format!("unknown action `{action_id}` ignored"));
                continue;
            }
            match value {
                Value::Null => {
                    let _ = keymap.set_binding(action_id, None);
                    applied_count += 1;
                }
                Value::String(raw_chord) if raw_chord.trim().is_empty() => {
                    let _ = keymap.set_binding(action_id, None);
                    applied_count += 1;
                }
                Value::String(raw_chord) => match KeyChord::parse(raw_chord) {
                    Ok(chord) => {
                        let _ = keymap.set_binding(action_id, Some(chord));
                        applied_count += 1;
                    }
                    Err(err) => {
                        details.push(format!("action `{action_id}`: {err}"));
                    }
                },
                other => {
                    details.push(format!(
                        "action `{action_id}`: expected shortcut string or null, got {other}"
                    ));
                }
            }
        }

        let warning = if details.is_empty() {
            None
        } else {
            let fell_back_to_defaults = applied_count == 0;
            let summary = if fell_back_to_defaults {
                "No valid bindings in keymap.json; using defaults (file left untouched).".to_owned()
            } else {
                format!(
                    "Ignored {} invalid entry(s) in keymap.json (file left untouched).",
                    details.len()
                )
            };
            Some(KeymapLoadWarning {
                path: path.to_path_buf(),
                summary,
                details,
                fell_back_to_defaults,
            })
        };

        KeymapLoadReport { keymap, warning }
    }

    /// Serializes the keymap overrides to pretty JSON (`version: 1`, `bindings: { ... }`).
    pub fn to_json_pretty(&self) -> Result<String> {
        let bindings = self
            .overrides
            .iter()
            .map(|(id, chord)| (id.clone(), chord.as_ref().map(KeyChord::to_config_string)))
            .collect();
        let file = KeymapDiskFile {
            version: KEYMAP_SCHEMA_VERSION,
            bindings,
        };
        serde_json::to_string_pretty(&file).context("serialize keymap.json")
    }

    /// Atomically persists the keymap overrides to `path`, creating parent directories if needed.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create keymap dir {}", parent.display()))?;
        }
        let json = self.to_json_pretty()?;
        let tmp_name = format!(
            ".{}.tmp-{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("keymap.json"),
            std::process::id()
        );
        let tmp_path = path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, format!("{json}\n"))
            .with_context(|| format!("write temporary keymap {}", tmp_path.display()))?;
        std::fs::rename(&tmp_path, path)
            .with_context(|| format!("commit keymap {}", path.display()))?;
        Ok(())
    }
}

/// Pure conflict detector: returns every [`KeyChord`] bound to two or more actions whose
/// [`ActionContext`]s overlap.
#[must_use]
pub fn detect_keymap_conflicts(keymap: &EffectiveKeymap) -> Vec<KeymapConflict> {
    let mut by_chord: BTreeMap<KeyChord, Vec<&'static ActionSpec>> = BTreeMap::new();
    for spec in ActionRegistry::all() {
        for chord in keymap.effective_chords(spec.id) {
            by_chord.entry(chord).or_default().push(spec);
        }
    }

    let mut conflicts = Vec::new();
    for (chord, specs) in by_chord {
        if specs.len() < 2 {
            continue;
        }
        let mut conflicting = Vec::new();
        for (i, spec) in specs.iter().enumerate() {
            let overlaps_other = specs
                .iter()
                .enumerate()
                .any(|(j, other)| i != j && spec.context.overlaps(other.context));
            if overlaps_other {
                conflicting.push(ConflictingAction {
                    id: spec.id,
                    title: spec.title,
                    context: spec.context,
                });
            }
        }
        if conflicting.len() >= 2 {
            conflicts.push(KeymapConflict {
                chord,
                actions: conflicting,
            });
        }
    }
    conflicts
}

/// Resolves the keymap config file path using the current process environment
/// (`WELLS_KEYMAP_PATH`, or `~/.config/wells/keymap.json`).
#[must_use]
pub fn resolve_keymap_path() -> Option<PathBuf> {
    resolve_keymap_path_with_env(|key| std::env::var(key).ok())
}

/// Pure path resolver accepting an environment lookup function for hermetic testing.
#[must_use]
pub fn resolve_keymap_path_with_env<F>(get_env: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(explicit) = get_env(ENV_WELLS_KEYMAP_PATH) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = get_env("HOME")?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(trimmed)
            .join(".config")
            .join("wells")
            .join("keymap.json"),
    )
}

/// Resolves a key chord using the built-in Herdr macOS defaults. `platform` is Cmd on macOS.
#[must_use]
pub fn resolve(
    platform: bool,
    shift: bool,
    control: bool,
    alt: bool,
    key: &str,
) -> Option<ShortcutAction> {
    EffectiveKeymap::defaults().resolve(platform, shift, control, alt, key)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use super::{
        ActionContext, ActionRegistry, ENV_WELLS_KEYMAP_PATH, EffectiveKeymap, KeyChord,
        ShortcutAction, detect_keymap_conflicts, resolve, resolve_keymap_path_with_env,
    };

    fn all_shortcut_action_variants() -> Vec<ShortcutAction> {
        let mut variants = vec![
            ShortcutAction::OpenSettings,
            ShortcutAction::Hide,
            ShortcutAction::HideOthers,
            ShortcutAction::OpenPalette,
            ShortcutAction::OpenActionPalette,
            ShortcutAction::ToggleAgents,
            ShortcutAction::JumpToNeedsYou,
            ShortcutAction::ToggleSidebar,
            ShortcutAction::ToggleHistory,
            ShortcutAction::ToggleInspector,
            ShortcutAction::ToggleRadar,
            ShortcutAction::Refresh,
            ShortcutAction::NewSpace,
            ShortcutAction::NewSession,
            ShortcutAction::NewTab,
            ShortcutAction::NewClaudeTab,
            ShortcutAction::SplitRight,
            ShortcutAction::SplitDown,
            ShortcutAction::ToggleZoomPane,
            ShortcutAction::EqualizeSplits,
            ShortcutAction::GrowSplit,
            ShortcutAction::ShrinkSplit,
            ShortcutAction::SwapLeft,
            ShortcutAction::SwapRight,
            ShortcutAction::SwapUp,
            ShortcutAction::SwapDown,
            ShortcutAction::GoLeft,
            ShortcutAction::GoRight,
            ShortcutAction::GoUp,
            ShortcutAction::GoDown,
            ShortcutAction::ClosePane,
            ShortcutAction::CloseTab,
            ShortcutAction::ReopenClosedTab,
            ShortcutAction::NextTab,
            ShortcutAction::PreviousTab,
            ShortcutAction::RenameTab,
            ShortcutAction::TogglePinTab,
            ShortcutAction::MoveTabLeft,
            ShortcutAction::MoveTabRight,
            ShortcutAction::NextAgent,
            ShortcutAction::PreviousAgent,
            ShortcutAction::NextAttentionAgent,
            ShortcutAction::FindInTerminal,
            ShortcutAction::ClearTerminal,
            ShortcutAction::ZoomIn,
            ShortcutAction::ZoomOut,
            ShortcutAction::ResetFontSize,
            ShortcutAction::TerminalLineStart,
            ShortcutAction::TerminalLineEnd,
            ShortcutAction::TerminalClearLine,
            ShortcutAction::TerminalWordLeft,
            ShortcutAction::TerminalWordRight,
            ShortcutAction::TerminalDeleteWord,
            ShortcutAction::LayoutSwitch,
            ShortcutAction::LayoutDuplicate,
            ShortcutAction::LayoutReset,
            ShortcutAction::LayoutTogglePanel,
            ShortcutAction::LayoutResize,
            ShortcutAction::LayoutDelete,
            ShortcutAction::ExtensionInvoke,
            ShortcutAction::PanelFocus,
            ShortcutAction::InboxMarkAllRead,
            ShortcutAction::InboxClear,
            ShortcutAction::InboxOpenLatest,
            ShortcutAction::GitOpenInEditor,
            ShortcutAction::GitShowDiff,
            ShortcutAction::GitOpenPr,
            ShortcutAction::GitOpenView,
            ShortcutAction::GitStage,
            ShortcutAction::GitUnstage,
            ShortcutAction::GitDiscard,
            ShortcutAction::GitCommit,
            ShortcutAction::GitSwitchBranch,
            ShortcutAction::GitCreateBranch,
            ShortcutAction::GitDeleteBranch,
            ShortcutAction::GitStash,
            ShortcutAction::GitStashApply,
            ShortcutAction::GitStashPop,
            ShortcutAction::GitStashDrop,
            ShortcutAction::GitFetch,
            ShortcutAction::GitPull,
            ShortcutAction::GitPush,
            ShortcutAction::GitCreatePr,
            ShortcutAction::GitSelectCommit,
            ShortcutAction::GitCheckoutCommit,
            ShortcutAction::GitCreateTag,
            ShortcutAction::GitDeleteTag,
            ShortcutAction::GitPushTag,
            ShortcutAction::GitCherryPick,
            ShortcutAction::GitRevert,
            ShortcutAction::GitReset,
            ShortcutAction::GitUndoCommit,
            ShortcutAction::GitMerge,
            ShortcutAction::GitRebase,
            ShortcutAction::GitRenameBranch,
            ShortcutAction::GitDeleteRemoteBranch,
            ShortcutAction::GitPullRebase,
            ShortcutAction::GitFetchAll,
            ShortcutAction::GitContinue,
            ShortcutAction::GitAbort,
            ShortcutAction::GitSkip,
            ShortcutAction::GitResolve,
            ShortcutAction::GitLogScope,
            ShortcutAction::GitSearch,
            ShortcutAction::GitShowGraph,
            ShortcutAction::GitShowChanges,
            ShortcutAction::IssuesOpen,
            ShortcutAction::IssuesStart,
            ShortcutAction::IssuesOpenInBrowser,
            ShortcutAction::HistoryOpen,
            ShortcutAction::HistoryImportEnable,
            ShortcutAction::HistoryForget,
            ShortcutAction::HistoryResume,
            ShortcutAction::DevToolsOpen,
            ShortcutAction::DevToolsRefresh,
            ShortcutAction::DevToolsEnableSource,
            ShortcutAction::DevToolsSelect,
            ShortcutAction::DevToolsLogs,
            ShortcutAction::DevToolsDescribe,
            ShortcutAction::DevToolsCancel,
            ShortcutAction::DevToolsOpenLink,
            ShortcutAction::DevToolsAddEntry,
            ShortcutAction::DevToolsRemoveEntry,
            ShortcutAction::MigrateHerdrPreview,
            ShortcutAction::MigrateHerdrApply,
            ShortcutAction::MigrateRollback,
            ShortcutAction::SkillsOpen,
            ShortcutAction::SkillsSyncPreview,
            ShortcutAction::SkillsSync,
            ShortcutAction::WorkflowOpen,
        ];
        for i in 1..=9 {
            variants.push(ShortcutAction::SelectTab(i));
        }
        // Exhaustive compile-time guard: adding a ShortcutAction variant requires updating this list.
        for variant in &variants {
            match variant {
                ShortcutAction::OpenSettings
                | ShortcutAction::Hide
                | ShortcutAction::HideOthers
                | ShortcutAction::OpenPalette
                | ShortcutAction::OpenActionPalette
                | ShortcutAction::ToggleAgents
                | ShortcutAction::JumpToNeedsYou
                | ShortcutAction::ToggleSidebar
                | ShortcutAction::ToggleHistory
                | ShortcutAction::ToggleInspector
                | ShortcutAction::ToggleRadar
                | ShortcutAction::Refresh
                | ShortcutAction::NewSpace
                | ShortcutAction::NewSession
                | ShortcutAction::NewTab
                | ShortcutAction::NewClaudeTab
                | ShortcutAction::SplitRight
                | ShortcutAction::SplitDown
                | ShortcutAction::ToggleZoomPane
                | ShortcutAction::EqualizeSplits
                | ShortcutAction::GrowSplit
                | ShortcutAction::ShrinkSplit
                | ShortcutAction::SwapLeft
                | ShortcutAction::SwapRight
                | ShortcutAction::SwapUp
                | ShortcutAction::SwapDown
                | ShortcutAction::GoLeft
                | ShortcutAction::GoRight
                | ShortcutAction::GoUp
                | ShortcutAction::GoDown
                | ShortcutAction::ClosePane
                | ShortcutAction::CloseTab
                | ShortcutAction::ReopenClosedTab
                | ShortcutAction::NextTab
                | ShortcutAction::PreviousTab
                | ShortcutAction::SelectTab(_)
                | ShortcutAction::RenameTab
                | ShortcutAction::TogglePinTab
                | ShortcutAction::MoveTabLeft
                | ShortcutAction::MoveTabRight
                | ShortcutAction::NextAgent
                | ShortcutAction::PreviousAgent
                | ShortcutAction::NextAttentionAgent
                | ShortcutAction::FindInTerminal
                | ShortcutAction::ClearTerminal
                | ShortcutAction::ZoomIn
                | ShortcutAction::ZoomOut
                | ShortcutAction::ResetFontSize
                | ShortcutAction::TerminalLineStart
                | ShortcutAction::TerminalLineEnd
                | ShortcutAction::TerminalClearLine
                | ShortcutAction::TerminalWordLeft
                | ShortcutAction::TerminalWordRight
                | ShortcutAction::TerminalDeleteWord
                | ShortcutAction::LayoutSwitch
                | ShortcutAction::LayoutDuplicate
                | ShortcutAction::LayoutReset
                | ShortcutAction::LayoutTogglePanel
                | ShortcutAction::LayoutResize
                | ShortcutAction::LayoutDelete
                | ShortcutAction::ExtensionInvoke
                | ShortcutAction::PanelFocus
                | ShortcutAction::InboxMarkAllRead
                | ShortcutAction::InboxClear
                | ShortcutAction::InboxOpenLatest
                | ShortcutAction::GitOpenInEditor
                | ShortcutAction::GitShowDiff
                | ShortcutAction::GitOpenPr
                | ShortcutAction::GitOpenView
                | ShortcutAction::GitStage
                | ShortcutAction::GitUnstage
                | ShortcutAction::GitDiscard
                | ShortcutAction::GitCommit
                | ShortcutAction::GitSwitchBranch
                | ShortcutAction::GitCreateBranch
                | ShortcutAction::GitDeleteBranch
                | ShortcutAction::GitStash
                | ShortcutAction::GitStashApply
                | ShortcutAction::GitStashPop
                | ShortcutAction::GitStashDrop
                | ShortcutAction::GitFetch
                | ShortcutAction::GitPull
                | ShortcutAction::GitPush
                | ShortcutAction::GitCreatePr
                | ShortcutAction::GitSelectCommit
                | ShortcutAction::GitCheckoutCommit
                | ShortcutAction::GitCreateTag
                | ShortcutAction::GitDeleteTag
                | ShortcutAction::GitPushTag
                | ShortcutAction::GitCherryPick
                | ShortcutAction::GitRevert
                | ShortcutAction::GitReset
                | ShortcutAction::GitUndoCommit
                | ShortcutAction::GitMerge
                | ShortcutAction::GitRebase
                | ShortcutAction::GitRenameBranch
                | ShortcutAction::GitDeleteRemoteBranch
                | ShortcutAction::GitPullRebase
                | ShortcutAction::GitFetchAll
                | ShortcutAction::GitContinue
                | ShortcutAction::GitAbort
                | ShortcutAction::GitSkip
                | ShortcutAction::GitResolve
                | ShortcutAction::GitLogScope
                | ShortcutAction::GitSearch
                | ShortcutAction::GitShowGraph
                | ShortcutAction::GitShowChanges
                | ShortcutAction::IssuesOpen
                | ShortcutAction::IssuesStart
                | ShortcutAction::IssuesOpenInBrowser
                | ShortcutAction::HistoryOpen
                | ShortcutAction::HistoryImportEnable
                | ShortcutAction::HistoryForget
                | ShortcutAction::HistoryResume
                | ShortcutAction::DevToolsOpen
                | ShortcutAction::DevToolsRefresh
                | ShortcutAction::DevToolsEnableSource
                | ShortcutAction::DevToolsSelect
                | ShortcutAction::DevToolsLogs
                | ShortcutAction::DevToolsDescribe
                | ShortcutAction::DevToolsCancel
                | ShortcutAction::DevToolsOpenLink
                | ShortcutAction::DevToolsAddEntry
                | ShortcutAction::DevToolsRemoveEntry
                | ShortcutAction::MigrateHerdrPreview
                | ShortcutAction::MigrateHerdrApply
                | ShortcutAction::MigrateRollback
                | ShortcutAction::SkillsOpen
                | ShortcutAction::SkillsSyncPreview
                | ShortcutAction::SkillsSync
                | ShortcutAction::WorkflowOpen => {}
            }
        }
        variants
    }

    #[test]
    fn action_registry_is_complete_unique_and_conflict_free() {
        let specs = ActionRegistry::all();
        assert!(!specs.is_empty());

        let mut seen_ids = HashSet::new();
        let mut seen_actions = HashSet::new();
        for spec in specs {
            assert!(!spec.id.trim().is_empty(), "action id must be non-empty");
            assert!(
                !spec.title.trim().is_empty(),
                "action title must be non-empty for {}",
                spec.id
            );
            assert!(
                !spec.description.trim().is_empty(),
                "action description must be non-empty for {}",
                spec.id
            );
            assert!(
                seen_ids.insert(spec.id),
                "duplicate action id `{}`",
                spec.id
            );
            assert!(
                seen_actions.insert(spec.action),
                "duplicate ShortcutAction variant for `{}`",
                spec.id
            );
        }

        for variant in all_shortcut_action_variants() {
            assert!(
                ActionRegistry::by_action(variant).is_some(),
                "ShortcutAction::{variant:?} is missing from ActionRegistry"
            );
        }

        let defaults = EffectiveKeymap::defaults();
        let conflicts = detect_keymap_conflicts(&defaults);
        assert!(
            conflicts.is_empty(),
            "built-in default keymap must have zero conflicts, got: {conflicts:?}"
        );
        // F25/F31/Herdr invariant: bare Cmd+F stays unbound by default.
        assert_eq!(resolve(true, false, false, false, "f"), None);
    }

    #[test]
    fn resolves_herdr_lifecycle_navigation_and_terminal_chords() {
        assert_eq!(
            resolve(true, false, false, false, "w"),
            Some(ShortcutAction::ClosePane)
        );
        assert_eq!(
            resolve(true, true, false, false, "w"),
            Some(ShortcutAction::CloseTab)
        );
        assert_eq!(
            resolve(false, false, true, false, "tab"),
            Some(ShortcutAction::NextTab)
        );
        assert_eq!(
            resolve(false, true, true, false, "tab"),
            Some(ShortcutAction::PreviousTab)
        );
        assert_eq!(
            resolve(true, true, false, false, "]"),
            Some(ShortcutAction::NextTab)
        );
        assert_eq!(
            resolve(true, false, false, false, "]"),
            Some(ShortcutAction::NextAgent)
        );
        assert_eq!(
            resolve(true, false, false, false, "["),
            Some(ShortcutAction::PreviousAgent)
        );
        assert_eq!(
            resolve(true, false, false, true, "j"),
            Some(ShortcutAction::NextAttentionAgent)
        );
        assert_eq!(
            resolve(true, true, false, false, "j"),
            Some(ShortcutAction::IssuesOpen)
        );
        assert_eq!(
            resolve(true, false, false, false, "y"),
            Some(ShortcutAction::ToggleHistory)
        );
        assert_eq!(
            resolve(true, false, false, false, "h"),
            Some(ShortcutAction::Hide)
        );
        assert_eq!(
            resolve(true, false, false, false, "b"),
            Some(ShortcutAction::ToggleSidebar)
        );
        assert_eq!(
            resolve(true, false, false, false, "3"),
            Some(ShortcutAction::SelectTab(3))
        );
        assert_eq!(
            resolve(false, false, false, true, "left"),
            Some(ShortcutAction::TerminalWordLeft)
        );
        assert_eq!(
            resolve(true, false, false, true, "right"),
            Some(ShortcutAction::GoRight)
        );
        assert_eq!(
            resolve(true, false, false, false, "l"),
            Some(ShortcutAction::NewClaudeTab)
        );
        assert_eq!(
            resolve(true, false, false, true, "h"),
            Some(ShortcutAction::HideOthers)
        );
        assert_eq!(resolve(true, true, false, true, "right"), None);
        assert_eq!(
            resolve(true, false, false, false, "backspace"),
            Some(ShortcutAction::TerminalClearLine)
        );
        assert_eq!(resolve(true, false, true, false, "w"), None);
        assert_eq!(
            resolve(true, true, false, false, "enter"),
            Some(ShortcutAction::ToggleZoomPane)
        );
        assert_eq!(
            resolve(true, false, false, true, "="),
            Some(ShortcutAction::EqualizeSplits)
        );
        assert_eq!(
            resolve(true, false, false, true, "]"),
            Some(ShortcutAction::GrowSplit)
        );
        assert_eq!(
            resolve(true, false, false, true, "["),
            Some(ShortcutAction::ShrinkSplit)
        );
        assert_eq!(
            resolve(false, false, true, true, "left"),
            Some(ShortcutAction::SwapLeft)
        );
        assert_eq!(
            resolve(false, false, true, true, "right"),
            Some(ShortcutAction::SwapRight)
        );
        assert_eq!(
            resolve(false, false, true, true, "up"),
            Some(ShortcutAction::SwapUp)
        );
        assert_eq!(
            resolve(false, false, true, true, "down"),
            Some(ShortcutAction::SwapDown)
        );
        assert_eq!(resolve(true, false, false, false, "f"), None);
        assert_eq!(
            resolve(true, true, false, false, "f"),
            Some(ShortcutAction::FindInTerminal)
        );
        assert_eq!(
            resolve(true, false, false, false, "k"),
            Some(ShortcutAction::ClearTerminal)
        );
        assert_eq!(
            resolve(true, false, false, false, "="),
            Some(ShortcutAction::ZoomIn)
        );
        assert_eq!(
            resolve(true, true, false, false, "="),
            Some(ShortcutAction::ZoomIn)
        );
        assert_eq!(
            resolve(true, false, false, false, "+"),
            Some(ShortcutAction::ZoomIn)
        );
        assert_eq!(
            resolve(true, false, false, false, "-"),
            Some(ShortcutAction::ZoomOut)
        );
        assert_eq!(
            resolve(true, false, false, false, "0"),
            Some(ShortcutAction::ResetFontSize)
        );
        assert_eq!(
            resolve(true, false, false, false, ","),
            Some(ShortcutAction::OpenSettings)
        );
        assert_eq!(
            resolve(true, false, false, false, "p"),
            Some(ShortcutAction::OpenPalette)
        );
        assert_eq!(
            resolve(true, true, false, false, "p"),
            Some(ShortcutAction::OpenActionPalette)
        );
        assert_eq!(
            resolve(true, false, false, false, "/"),
            Some(ShortcutAction::OpenActionPalette)
        );
    }

    #[test]
    fn chord_parse_format_and_error_cases() {
        let cases = [
            ("cmd+shift+r", "cmd+shift+r", "⌘⇧R"),
            ("SHIFT+CMD+r", "cmd+shift+r", "⌘⇧R"),
            ("ctrl+opt+left", "ctrl+alt+left", "⌃⌥←"),
            ("option+backspace", "alt+backspace", "⌥⌫"),
            ("cmd+return", "cmd+enter", "⌘↩"),
            ("cmd++", "cmd+plus", "⌘+"),
            ("cmd+plus", "cmd+plus", "⌘+"),
            ("⌘⇧D", "cmd+shift+d", "⌘⇧D"),
            ("⌃⌥↓", "ctrl+alt+down", "⌃⌥↓"),
            ("f5", "f5", "F5"),
        ];
        for (input, expected_config, expected_badge) in cases {
            let parsed = KeyChord::parse(input)
                .unwrap_or_else(|err| panic!("expected `{input}` to parse, got {err}"));
            assert_eq!(parsed.to_config_string(), expected_config);
            assert_eq!(parsed.display_badge(), expected_badge);
            let round_trip = KeyChord::parse(&parsed.to_config_string()).expect("round-trip");
            assert_eq!(round_trip, parsed);
        }

        for invalid in [
            "",
            "   ",
            "cmd+",
            "+d",
            "cmd+cmd+d",
            "cmd+shift",
            "bogus+d",
            "cmd+nonexistent_key",
            "cmd+\n",
            "⌘",
        ] {
            assert!(
                KeyChord::parse(invalid).is_err(),
                "expected `{invalid}` to fail parsing"
            );
        }
    }

    #[test]
    fn context_overlap_rules_distinguish_global_workspace_terminal_and_overlay() {
        assert!(ActionContext::Global.overlaps(ActionContext::Terminal));
        assert!(ActionContext::Global.overlaps(ActionContext::Overlay));
        assert!(ActionContext::Workspace.overlaps(ActionContext::Terminal));
        assert!(ActionContext::Terminal.overlaps(ActionContext::Terminal));
        assert!(ActionContext::Overlay.overlaps(ActionContext::Overlay));
        // Overlay is disjoint from Workspace and Terminal.
        assert!(!ActionContext::Overlay.overlaps(ActionContext::Terminal));
        assert!(!ActionContext::Overlay.overlaps(ActionContext::Workspace));
        assert!(!ActionContext::Terminal.overlaps(ActionContext::Overlay));
    }

    #[test]
    fn custom_overrides_unbinding_conflict_detection_and_reset() {
        let mut keymap = EffectiveKeymap::defaults();
        let custom_chord = KeyChord::parse("cmd+shift+r").unwrap();

        // Rebind SplitRight to an unused chord -> resolves cleanly, zero conflicts.
        keymap
            .set_binding("pane.split_right", Some(custom_chord.clone()))
            .unwrap();
        assert!(keymap.is_customized("pane.split_right"));
        assert_eq!(keymap.resolve(true, false, false, false, "d"), None);
        assert_eq!(
            keymap.resolve(true, true, false, false, "r"),
            Some(ShortcutAction::SplitRight)
        );
        assert!(detect_keymap_conflicts(&keymap).is_empty());

        // Deliberately collide Terminal action `pane.split_down` with Global `workspace.toggle_sidebar` (`cmd+b`).
        let cmd_b = KeyChord::parse("cmd+b").unwrap();
        keymap
            .set_binding("pane.split_down", Some(cmd_b.clone()))
            .unwrap();
        let conflicts = detect_keymap_conflicts(&keymap);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].chord, cmd_b);
        let ids: Vec<&str> = conflicts[0].actions.iter().map(|a| a.id).collect();
        assert!(ids.contains(&"pane.split_down"));
        assert!(ids.contains(&"workspace.toggle_sidebar"));

        // Unbinding an action removes both primary and aliases.
        keymap.set_binding("tab.next", None).unwrap();
        assert_eq!(keymap.primary_chord("tab.next"), None);
        assert!(keymap.effective_chords("tab.next").is_empty());
        assert_eq!(keymap.resolve(false, false, true, false, "tab"), None);

        // Reset restores all defaults and clears conflicts.
        keymap.reset_to_defaults();
        assert!(!keymap.has_overrides());
        assert!(detect_keymap_conflicts(&keymap).is_empty());
        assert_eq!(
            keymap.resolve(true, false, false, false, "d"),
            Some(ShortcutAction::SplitRight)
        );
        assert_eq!(
            keymap.resolve(false, false, true, false, "tab"),
            Some(ShortcutAction::NextTab)
        );
    }

    #[test]
    fn malformed_and_partial_keymap_configs_fall_back_safely_without_mutating_file() {
        let dir = PathBuf::from(format!("/tmp/wells-keymap-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        // 1. Broken JSON -> falls back to full defaults and preserves exact bytes on disk.
        let broken_path = dir.join("broken.json");
        let broken_raw = "{ not valid json !!!";
        std::fs::write(&broken_path, broken_raw).unwrap();
        let report = EffectiveKeymap::load_from_path(&broken_path);
        assert_eq!(report.keymap, EffectiveKeymap::defaults());
        let warning = report.warning.expect("warning for malformed json");
        assert!(warning.fell_back_to_defaults);
        assert_eq!(std::fs::read_to_string(&broken_path).unwrap(), broken_raw);

        // 2. Unsupported schema version -> full fallback, file untouched.
        let bad_ver_path = dir.join("bad-version.json");
        let bad_ver_raw = r#"{"version": 99, "bindings": {"pane.split_right": "cmd+shift+r"}}"#;
        std::fs::write(&bad_ver_path, bad_ver_raw).unwrap();
        let report = EffectiveKeymap::load_from_path(&bad_ver_path);
        assert_eq!(report.keymap, EffectiveKeymap::defaults());
        assert!(report.warning.unwrap().fell_back_to_defaults);
        assert_eq!(std::fs::read_to_string(&bad_ver_path).unwrap(), bad_ver_raw);

        // 3. Partial valid + invalid entries -> applies valid override, warns on invalid, file untouched.
        let partial_path = dir.join("partial.json");
        let partial_raw = r#"{
  "version": 1,
  "bindings": {
    "pane.split_right": "cmd+shift+r",
    "does.not.exist": "cmd+j",
    "pane.split_down": "cmd+not_a_key",
    "terminal.clear": ""
  }
}"#;
        std::fs::write(&partial_path, partial_raw).unwrap();
        let report = EffectiveKeymap::load_from_path(&partial_path);
        assert_eq!(
            report.keymap.resolve(true, true, false, false, "r"),
            Some(ShortcutAction::SplitRight)
        );
        assert_eq!(report.keymap.primary_chord("terminal.clear"), None);
        // Invalid entry left at default.
        assert_eq!(
            report.keymap.primary_chord("pane.split_down"),
            Some(KeyChord::parse("cmd+shift+d").unwrap())
        );
        let warning = report.warning.expect("warning for invalid entries");
        assert!(!warning.fell_back_to_defaults);
        assert_eq!(warning.details.len(), 2);
        assert_eq!(std::fs::read_to_string(&partial_path).unwrap(), partial_raw);

        // 4. Flat map format without `bindings` wrapper is also supported.
        let flat_path = dir.join("flat.json");
        std::fs::write(&flat_path, r#"{"tab.new": "cmd+shift+t"}"#).unwrap();
        let report = EffectiveKeymap::load_from_path(&flat_path);
        assert!(report.warning.is_none());
        assert_eq!(
            report.keymap.primary_chord("tab.new"),
            Some(KeyChord::parse("cmd+shift+t").unwrap())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn action_search_matches_id_title_description_context_params_and_live_chord() {
        let mut keymap = EffectiveKeymap::defaults();
        keymap
            .set_binding(
                "pane.split_right",
                Some(KeyChord::parse("cmd+shift+r").unwrap()),
            )
            .unwrap();

        // Match by stable ID.
        let by_id = ActionRegistry::search(&keymap, "pane.split_right");
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0].action, ShortcutAction::SplitRight);

        // Match by updated live effective chord badge and config string.
        let by_badge = ActionRegistry::search(&keymap, "⌘⇧R");
        assert_eq!(by_badge.len(), 1);
        assert_eq!(by_badge[0].id, "pane.split_right");
        let by_config = ActionRegistry::search(&keymap, "cmd+shift+r");
        assert_eq!(by_config.len(), 1);
        assert_eq!(by_config[0].id, "pane.split_right");

        // Match by context.
        let terminal_actions = ActionRegistry::search(&keymap, "terminal");
        assert!(
            terminal_actions
                .iter()
                .any(|spec| spec.id == "terminal.find")
        );
        assert!(
            terminal_actions
                .iter()
                .any(|spec| spec.id == "pane.split_right")
        );

        // Match by parameter name.
        let by_param = ActionRegistry::search(&keymap, "scrollback query");
        assert!(by_param.iter().any(|spec| spec.id == "terminal.find"));
    }

    #[test]
    fn resolves_keymap_path_from_env_override_or_home() {
        let explicit = resolve_keymap_path_with_env(|key| match key {
            ENV_WELLS_KEYMAP_PATH => Some("/tmp/custom-keymap.json".to_owned()),
            "HOME" => Some("/Users/tester".to_owned()),
            _ => None,
        });
        assert_eq!(explicit, Some(PathBuf::from("/tmp/custom-keymap.json")));

        let default_home = resolve_keymap_path_with_env(|key| match key {
            "HOME" => Some("/Users/tester".to_owned()),
            _ => None,
        });
        assert_eq!(
            default_home,
            Some(PathBuf::from("/Users/tester/.config/wells/keymap.json"))
        );
    }
}
