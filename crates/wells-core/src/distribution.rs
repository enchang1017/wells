//! Pure update policy for macOS distribution (F50, ADR-0041).
//!
//! Decides whether a release may be announced, verified or installed. Performs no I/O,
//! never contacts the network, and never restarts a daemon or session.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    Manual,
    #[default]
    Notify,
    Automatic,
}

impl UpdateMode {
    pub const ALL: [Self; 3] = [Self::Manual, Self::Notify, Self::Automatic];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Notify => "notify",
            Self::Automatic => "automatic",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::Notify => "Notify",
            Self::Automatic => "Automatic",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.id().eq_ignore_ascii_case(raw.trim()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Background,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefuseReason {
    InvalidVersion,
    Older,
    Checksum,
    Signature,
}

impl RefuseReason {
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::InvalidVersion => "the release version is not X.Y.Z",
            Self::Older => "the release is older than the installed build",
            Self::Checksum => "the package SHA-256 does not match the feed",
            Self::Signature => "the app signature or bundle identity is invalid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "plan", content = "reason")]
pub enum UpdatePlan {
    Stay,
    NotifyOnly,
    DeferWhileBusy,
    Verify,
    Apply,
    Refuse(RefuseReason),
}

impl UpdatePlan {
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Stay => "stay",
            Self::NotifyOnly => "notify_only",
            Self::DeferWhileBusy => "defer_while_busy",
            Self::Verify => "verify",
            Self::Apply => "apply",
            Self::Refuse(_) => "refuse",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verification {
    pub checksum_ok: bool,
    pub signature_ok: bool,
    pub publisher_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseCandidate {
    pub version: String,
    pub build: Option<String>,
    pub verified: Option<Verification>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateContext {
    pub mode: UpdateMode,
    pub trigger: Trigger,
    pub current_version: String,
    pub candidate: Option<ReleaseCandidate>,
    pub sessions_live: bool,
    pub allow_rebuild: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Newer,
    SameBuild,
    Rebuild,
    Older,
    Invalid,
}

/// Chooses the next step for a release.
///
/// Background runs in manual mode never look at a candidate. Only a strictly newer
/// `X.Y.Z` is offered in the background; a different build of the same version is
/// installed only on an explicit request with `allow_rebuild`. Automatic installs need
/// a verified publisher and no running sessions; anything less only notifies.
#[must_use]
pub fn plan_update(ctx: &UpdateContext) -> UpdatePlan {
    if ctx.trigger == Trigger::Background && ctx.mode == UpdateMode::Manual {
        return UpdatePlan::Stay;
    }
    let Some(candidate) = ctx.candidate.as_ref() else {
        return UpdatePlan::Stay;
    };
    match compare_release(
        &ctx.current_version,
        &candidate.version,
        candidate.build.as_deref(),
    ) {
        Freshness::Invalid => return UpdatePlan::Refuse(RefuseReason::InvalidVersion),
        Freshness::Older => return UpdatePlan::Refuse(RefuseReason::Older),
        Freshness::SameBuild => return UpdatePlan::Stay,
        Freshness::Rebuild if ctx.trigger == Trigger::Background || !ctx.allow_rebuild => {
            return UpdatePlan::Stay;
        }
        Freshness::Rebuild | Freshness::Newer => {}
    }
    match ctx.trigger {
        Trigger::User => verified_plan(candidate.verified, UpdatePlan::Apply),
        Trigger::Background => background_plan(ctx, candidate),
    }
}

fn background_plan(ctx: &UpdateContext, candidate: &ReleaseCandidate) -> UpdatePlan {
    if ctx.mode == UpdateMode::Notify {
        return UpdatePlan::NotifyOnly;
    }
    if ctx.sessions_live {
        return UpdatePlan::DeferWhileBusy;
    }
    match candidate.verified {
        Some(check) if check.checksum_ok && check.signature_ok && !check.publisher_verified => {
            UpdatePlan::NotifyOnly
        }
        other => verified_plan(other, UpdatePlan::Apply),
    }
}

fn verified_plan(verified: Option<Verification>, ok: UpdatePlan) -> UpdatePlan {
    match verified {
        None => UpdatePlan::Verify,
        Some(check) if !check.checksum_ok => UpdatePlan::Refuse(RefuseReason::Checksum),
        Some(check) if !check.signature_ok => UpdatePlan::Refuse(RefuseReason::Signature),
        Some(_) => ok,
    }
}

/// Whether a release check may contact the network. A check the user starts is consent on
/// its own; background checks need the network switch and a mode other than manual.
#[must_use]
pub fn may_contact_network(mode: UpdateMode, allow_network: bool, trigger: Trigger) -> bool {
    match trigger {
        Trigger::User => true,
        Trigger::Background => allow_network && mode != UpdateMode::Manual,
    }
}

/// Compares an installed `X.Y.Z[+build]` with a candidate version and optional build.
#[must_use]
pub fn compare_release(current: &str, candidate: &str, candidate_build: Option<&str>) -> Freshness {
    let (current_core, current_build) = split_build(current);
    let (candidate_core, inline_build) = split_build(candidate);
    let candidate_build = candidate_build.or(inline_build);
    let (Some(left), Some(right)) = (parse_xyz(current_core), parse_xyz(candidate_core)) else {
        return Freshness::Invalid;
    };
    if right > left {
        return Freshness::Newer;
    }
    if right < left {
        return Freshness::Older;
    }
    match (current_build, candidate_build) {
        (Some(a), Some(b)) if a != b => Freshness::Rebuild,
        _ => Freshness::SameBuild,
    }
}

#[must_use]
pub fn split_build(raw: &str) -> (&str, Option<&str>) {
    let raw = raw.trim();
    match raw.split_once('+') {
        Some((core, build)) if !build.trim().is_empty() => (core, Some(build.trim())),
        Some((core, _)) => (core, None),
        None => (raw, None),
    }
}

#[must_use]
pub fn parse_xyz(raw: &str) -> Option<[u64; 3]> {
    let mut parts = raw.trim().split('.');
    let major = parse_component(parts.next()?)?;
    let minor = parse_component(parts.next()?)?;
    let patch = parse_component(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some([major, minor, patch])
}

fn parse_component(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse().ok()
}

#[cfg(test)]
#[path = "distribution_tests.rs"]
mod tests;
