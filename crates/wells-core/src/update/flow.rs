//! Check, verify and apply a release from a local package or the configured feed.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::bundle::{APP_NAME, BUNDLE_ID, BundleInfo, inspect_bundle};
use super::install::{InstallReport, InstallTarget, install_staged, remove_path};
use super::manifest::{ReleaseManifest, archive_location, manifest_location, parse_manifest};
use super::settings::{FeedLocation, UpdateSettings};
use super::tools::UpdateTools;
use crate::distribution::{
    ReleaseCandidate, Trigger, UpdateContext, UpdateMode, UpdatePlan, Verification,
    may_contact_network, plan_update, split_build,
};
use crate::files::hash_file_sha256;

pub const ENV_WELLS_APP_DIR: &str = "WELLS_APP_DIR";
const LAST_CHECK_FILE: &str = "last-check.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateEnv {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub app: PathBuf,
    pub current_version: String,
    pub tools: UpdateTools,
}

impl UpdateEnv {
    /// Environment for this process: `WELLS_CONFIG_DIR`/`HOME`, `WELLS_APP_DIR`, `PATH`.
    pub fn from_process(state_dir: PathBuf) -> Result<Self, String> {
        let config_dir = crate::jira::default_config_dir().ok_or_else(|| {
            "cannot find the Wells config dir: set HOME or WELLS_CONFIG_DIR".to_owned()
        })?;
        let app_dir = std::env::var(ENV_WELLS_APP_DIR).ok();
        let exe = std::env::current_exe().ok();
        Ok(Self {
            config_dir,
            state_dir,
            app: resolve_app_path(app_dir.as_deref(), exe.as_deref()),
            current_version: crate::BINARY_VERSION.to_owned(),
            tools: UpdateTools::default(),
        })
    }

    #[must_use]
    pub fn updates_dir(&self) -> PathBuf {
        self.state_dir.join("updates")
    }

    #[must_use]
    pub fn target(&self, settings: &UpdateSettings) -> InstallTarget {
        InstallTarget {
            app: self.app.clone(),
            cli: settings.cli_path.clone(),
            backup_dir: self.updates_dir().join("previous"),
        }
    }

    /// Version of the installed app, or of this binary when no app is installed.
    #[must_use]
    pub fn installed_version(&self) -> String {
        super::bundle::bundled_cli_version(&self.tools, &self.app.join(super::bundle::BUNDLE_CLI))
            .unwrap_or_else(|_| self.current_version.clone())
    }

    #[must_use]
    pub fn last_check(&self) -> Option<UpdateOutcome> {
        let raw = fs::read_to_string(self.updates_dir().join(LAST_CHECK_FILE)).ok()?;
        serde_json::from_str(&raw).ok()
    }
}

/// `WELLS_APP_DIR/Wells.app`, else the bundle containing this executable, else `/Applications`.
#[must_use]
pub fn resolve_app_path(app_dir: Option<&str>, exe: Option<&Path>) -> PathBuf {
    if let Some(dir) = app_dir.map(str::trim).filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir).join(APP_NAME);
    }
    exe.and_then(|exe| {
        exe.ancestors()
            .find(|dir| dir.extension().is_some_and(|ext| ext == "app"))
            .map(Path::to_path_buf)
    })
    .unwrap_or_else(|| PathBuf::from("/Applications").join(APP_NAME))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRequest {
    pub trigger: Trigger,
    pub package: Option<PathBuf>,
    pub install: bool,
    pub allow_rebuild: bool,
    pub sessions_live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateOutcome {
    pub plan: String,
    pub offered: Option<String>,
    pub network_used: bool,
    pub installed: Option<String>,
    pub previous: Option<String>,
    pub cli_updated: bool,
    pub message: String,
}

impl UpdateOutcome {
    fn new(plan: UpdatePlan, offered: Option<String>, network_used: bool, message: String) -> Self {
        Self {
            plan: plan.id().to_owned(),
            offered,
            network_used,
            installed: None,
            previous: None,
            cli_updated: false,
            message,
        }
    }

    fn with_install(mut self, report: InstallReport) -> Self {
        self.installed = Some(report.installed);
        self.previous = report.previous;
        self.cli_updated = report.cli_updated;
        self
    }
}

enum Offer {
    Manifest {
        at: FeedLocation,
        manifest: ReleaseManifest,
    },
    Bundle(PathBuf, String),
}

impl Offer {
    fn version(&self) -> String {
        match self {
            Self::Manifest { manifest, .. } => manifest.full_version(),
            Self::Bundle(_, version) => version.clone(),
        }
    }
}

/// Runs one update request and records the outcome for `wells update status` and Settings.
pub fn run_update(
    env: &UpdateEnv,
    settings: &UpdateSettings,
    request: &UpdateRequest,
) -> Result<UpdateOutcome, String> {
    let outcome = evaluate(env, settings, request)?;
    let _ = record(env, &outcome);
    Ok(outcome)
}

fn evaluate(
    env: &UpdateEnv,
    settings: &UpdateSettings,
    request: &UpdateRequest,
) -> Result<UpdateOutcome, String> {
    if request.trigger == Trigger::Background && settings.mode == UpdateMode::Manual {
        let message = "Manual mode: no background update checks.".to_owned();
        return Ok(UpdateOutcome::new(UpdatePlan::Stay, None, false, message));
    }
    let source = resolve_source(settings, request.package.as_deref())?;
    let network = source.is_network();
    if network && !may_contact_network(settings.mode, settings.allow_network, request.trigger) {
        let message = format!(
            "Background update checks are off, so {} was not contacted. Check now with \
             `wells update check`, or turn them on with `wells update policy --network on`.",
            source.display()
        );
        return Ok(UpdateOutcome::new(UpdatePlan::Stay, None, false, message));
    }
    let offer = read_offer(env, &source)?;
    let installed = env.installed_version();
    let first = plan_update(&context(&installed, settings, request, &offer, None));
    if !request.install || first != UpdatePlan::Verify {
        return Ok(describe(first, &offer, network, request.install));
    }
    let staging = env.target(settings).staging_dir();
    let result = verify_and_install(env, &installed, settings, request, &offer, &staging);
    let _ = remove_path(&staging);
    result.map(|(plan, report)| {
        let outcome = describe(plan, &offer, network, true);
        report.map_or(outcome.clone(), |report| outcome.with_install(report))
    })
}

fn resolve_source(
    settings: &UpdateSettings,
    package: Option<&Path>,
) -> Result<FeedLocation, String> {
    if let Some(path) = package {
        let path = absolute(path)?;
        return Ok(FeedLocation::Path(path));
    }
    settings.feed_location()
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|err| format!("cannot resolve {}: {err}", path.display()))
}

fn read_offer(env: &UpdateEnv, source: &FeedLocation) -> Result<Offer, String> {
    if let FeedLocation::Path(path) = source
        && path.extension().is_some_and(|ext| ext == "app")
    {
        let info = inspect_bundle(&env.tools, path)?;
        return Ok(Offer::Bundle(path.clone(), info.cli_version));
    }
    let at = manifest_location(source);
    let raw = match &at {
        FeedLocation::Path(path) => fs::read_to_string(path)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?,
        FeedLocation::Url(url) => {
            let dest = scratch_file(env, "manifest.json")?;
            env.tools.download(url, &dest)?;
            let raw = fs::read_to_string(&dest).map_err(|err| err.to_string());
            let _ = fs::remove_file(&dest);
            raw?
        }
    };
    let manifest = parse_manifest(&raw)?;
    Ok(Offer::Manifest { at, manifest })
}

fn scratch_file(env: &UpdateEnv, name: &str) -> Result<PathBuf, String> {
    let dir = env.updates_dir().join("download");
    fs::create_dir_all(&dir).map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    Ok(dir.join(name))
}

fn context(
    installed: &str,
    settings: &UpdateSettings,
    request: &UpdateRequest,
    offer: &Offer,
    verified: Option<Verification>,
) -> UpdateContext {
    let version = offer.version();
    let (core, build) = split_build(&version);
    UpdateContext {
        mode: settings.mode,
        trigger: request.trigger,
        current_version: installed.to_owned(),
        candidate: Some(ReleaseCandidate {
            version: core.to_owned(),
            build: build.map(str::to_owned),
            verified,
        }),
        sessions_live: request.sessions_live,
        allow_rebuild: request.allow_rebuild,
    }
}

fn verify_and_install(
    env: &UpdateEnv,
    installed: &str,
    settings: &UpdateSettings,
    request: &UpdateRequest,
    offer: &Offer,
    staging: &Path,
) -> Result<(UpdatePlan, Option<InstallReport>), String> {
    let (checksum_ok, staged) = stage(env, offer, staging)?;
    let verification = match &staged {
        Some(info) => verify(env, offer, info, checksum_ok),
        None => Verification {
            checksum_ok: false,
            signature_ok: false,
            publisher_verified: false,
        },
    };
    let plan = plan_update(&context(
        installed,
        settings,
        request,
        offer,
        Some(verification),
    ));
    match (plan, staged) {
        (UpdatePlan::Apply, Some(info)) => {
            let report = install_staged(&env.tools, &env.target(settings), &info)?;
            Ok((plan, Some(report)))
        }
        _ => Ok((plan, None)),
    }
}

fn stage(
    env: &UpdateEnv,
    offer: &Offer,
    staging: &Path,
) -> Result<(bool, Option<BundleInfo>), String> {
    fs::create_dir_all(staging)
        .map_err(|err| format!("cannot create {}: {err}", staging.display()))?;
    let app = staging.join(APP_NAME);
    match offer {
        Offer::Bundle(path, _) => {
            env.tools.copy_tree(path, &app)?;
            Ok((true, Some(inspect_bundle(&env.tools, &app)?)))
        }
        Offer::Manifest { at, manifest } => {
            let (archive, downloaded) = fetch_archive(env, at, manifest)?;
            let result = unpack_verified(env, &archive, manifest, staging);
            if downloaded {
                let _ = fs::remove_file(&archive);
            }
            result
        }
    }
}

fn unpack_verified(
    env: &UpdateEnv,
    archive: &Path,
    manifest: &ReleaseManifest,
    staging: &Path,
) -> Result<(bool, Option<BundleInfo>), String> {
    let (digest, _) = hash_file_sha256(archive).map_err(|err| err.to_string())?;
    if digest != manifest.sha256 {
        return Ok((false, None));
    }
    env.tools.unzip(archive, staging)?;
    let info = inspect_bundle(&env.tools, &staging.join(APP_NAME))?;
    Ok((true, Some(info)))
}

fn fetch_archive(
    env: &UpdateEnv,
    at: &FeedLocation,
    manifest: &ReleaseManifest,
) -> Result<(PathBuf, bool), String> {
    match archive_location(at, manifest)? {
        FeedLocation::Path(path) => Ok((path, false)),
        FeedLocation::Url(url) => {
            let dest = scratch_file(env, "package.zip")?;
            env.tools.download(&url, &dest)?;
            Ok((dest, true))
        }
    }
}

fn verify(env: &UpdateEnv, offer: &Offer, info: &BundleInfo, checksum_ok: bool) -> Verification {
    let offered = offer.version();
    let (core, build) = split_build(&offered);
    let (cli_core, cli_build) = split_build(&info.cli_version);
    let identity_ok = info.bundle_id == BUNDLE_ID
        && info.short_version == core
        && cli_core == core
        && (build.is_none() || build == cli_build);
    let installed_team = inspect_bundle(&env.tools, &env.app)
        .ok()
        .and_then(|installed| installed.signature.team().map(str::to_owned));
    Verification {
        checksum_ok,
        signature_ok: identity_ok && info.signature.is_valid(),
        publisher_verified: info.signature.team().is_some()
            && info.signature.team() == installed_team.as_deref(),
    }
}

fn describe(plan: UpdatePlan, offer: &Offer, network: bool, install: bool) -> UpdateOutcome {
    let version = offer.version();
    let message = match plan {
        UpdatePlan::Stay => format!("Wells is up to date (feed offers {version})."),
        UpdatePlan::NotifyOnly => format!(
            "Wells {version} is available. Install it from Settings or with `wells update apply`."
        ),
        UpdatePlan::DeferWhileBusy => {
            format!("Wells {version} is available; waiting until no sessions are running.")
        }
        UpdatePlan::Verify if !install => {
            format!("Wells {version} is available. Install it with `wells update apply`.")
        }
        UpdatePlan::Verify => format!("Wells {version} could not be verified."),
        UpdatePlan::Apply => format!(
            "Installed Wells {version}. The previous app is kept for `wells update rollback`; running sessions and the daemon were not touched."
        ),
        UpdatePlan::Refuse(reason) => format!(
            "Refused Wells {version}: {}. Nothing was changed.",
            reason.describe()
        ),
    };
    let mut outcome = UpdateOutcome::new(plan, Some(version), network, message);
    if plan == UpdatePlan::Verify && !install {
        outcome.plan = "available".to_owned();
    }
    outcome
}

fn record(env: &UpdateEnv, outcome: &UpdateOutcome) -> Result<(), String> {
    let dir = env.updates_dir();
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let body = serde_json::to_string_pretty(outcome).map_err(|err| err.to_string())?;
    fs::write(dir.join(LAST_CHECK_FILE), body).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_path_prefers_the_override_then_the_enclosing_bundle() {
        let inside = Path::new("/Applications/Wells.app/Contents/MacOS/wells");
        assert_eq!(
            resolve_app_path(Some("/tmp/w-x/apps"), Some(inside)),
            PathBuf::from("/tmp/w-x/apps/Wells.app")
        );
        assert_eq!(
            resolve_app_path(
                Some("  "),
                Some(Path::new("/Users/me/Wells.app/Contents/MacOS/wells"))
            ),
            PathBuf::from("/Users/me/Wells.app")
        );
        assert_eq!(
            resolve_app_path(None, Some(Path::new("/Users/me/.cargo/bin/wells"))),
            PathBuf::from("/Applications/Wells.app")
        );
    }

    #[test]
    fn background_checks_with_the_switch_off_never_reach_the_feed() {
        let root = std::env::temp_dir().join(format!("w-upd-flow-{}", std::process::id()));
        let env = UpdateEnv {
            config_dir: root.join("config"),
            state_dir: root.join("state"),
            app: root.join("Wells.app"),
            current_version: "0.2.0".to_owned(),
            tools: UpdateTools {
                search_path: root.join("no-bin").display().to_string(),
                timeout: std::time::Duration::from_secs(1),
            },
        };
        let settings = UpdateSettings {
            allow_network: false,
            ..UpdateSettings::default()
        };
        let request = UpdateRequest {
            trigger: Trigger::Background,
            package: None,
            install: true,
            allow_rebuild: false,
            sessions_live: false,
        };
        let outcome = evaluate(&env, &settings, &request).expect("outcome");
        assert_eq!(outcome.plan, "stay");
        assert!(!outcome.network_used);
        assert!(outcome.message.contains("Background update checks are off"));
        assert!(outcome.message.contains(crate::update::DEFAULT_FEED));
        assert!(!env.updates_dir().exists());
        let _ = fs::remove_dir_all(&root);
    }
}
