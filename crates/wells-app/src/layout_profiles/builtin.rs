use std::collections::BTreeMap;
use std::sync::OnceLock;

use super::model::{DockConfig, Docks, LAYOUT_PROFILE_VERSION, LayoutProfile};
use super::panels::{
    PANEL_GIT, PANEL_INBOX, PANEL_INSPECTOR, PANEL_OUTPUT, PANEL_QUICK_REPLY, PANEL_RADAR,
    PANEL_TEAMS,
};

pub const BUILTIN_DEFAULT: &str = "Default";
pub const BUILTIN_FOCUS: &str = "Focus";
pub const BUILTIN_REVIEW: &str = "Review";

pub const DEFAULT_LEFT_WIDTH: f32 = 252.0;
pub const DEFAULT_RIGHT_WIDTH: f32 = 320.0;
pub const DEFAULT_BOTTOM_HEIGHT: f32 = 120.0;
const REVIEW_RIGHT_WIDTH: f32 = 440.0;
const REVIEW_BOTTOM_HEIGHT: f32 = 180.0;

fn profile(name: &str, left: bool, right: bool, right_width: f32) -> LayoutProfile {
    LayoutProfile {
        version: LAYOUT_PROFILE_VERSION,
        name: name.to_owned(),
        based_on: None,
        docks: Docks {
            left: DockConfig::new(left, DEFAULT_LEFT_WIDTH, &[PANEL_TEAMS]),
            right: DockConfig::new(right, right_width, &[PANEL_RADAR, PANEL_INSPECTOR]),
            bottom: DockConfig::new(false, DEFAULT_BOTTOM_HEIGHT, &[]),
            extra: BTreeMap::new(),
        },
        extra: BTreeMap::new(),
    }
}

fn review() -> LayoutProfile {
    let mut review = profile(BUILTIN_REVIEW, true, true, REVIEW_RIGHT_WIDTH);
    review.docks.right = DockConfig::new(
        true,
        REVIEW_RIGHT_WIDTH,
        &[PANEL_INSPECTOR, PANEL_GIT, PANEL_INBOX],
    );
    review.docks.bottom = DockConfig::new(
        true,
        REVIEW_BOTTOM_HEIGHT,
        &[PANEL_QUICK_REPLY, PANEL_OUTPUT],
    );
    review
}

#[must_use]
pub fn builtin_profiles() -> &'static [LayoutProfile] {
    static PROFILES: OnceLock<Vec<LayoutProfile>> = OnceLock::new();
    PROFILES.get_or_init(|| {
        vec![
            profile(BUILTIN_DEFAULT, true, false, DEFAULT_RIGHT_WIDTH),
            profile(BUILTIN_FOCUS, false, false, DEFAULT_RIGHT_WIDTH),
            review(),
        ]
    })
}

#[must_use]
pub fn builtin(name: &str) -> Option<&'static LayoutProfile> {
    let name = name.trim();
    builtin_profiles()
        .iter()
        .find(|profile| profile.name.eq_ignore_ascii_case(name))
}

#[must_use]
pub fn default_profile() -> &'static LayoutProfile {
    &builtin_profiles()[0]
}

#[must_use]
pub fn origin_of(based_on: Option<&str>) -> &'static LayoutProfile {
    based_on.and_then(builtin).unwrap_or_else(default_profile)
}
