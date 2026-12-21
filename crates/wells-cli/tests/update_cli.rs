//! `wells update` across processes (F50, ADR-0046): local packages, a loopback feed, the
//! background network switch, rollback, failure recovery, and running work left alone.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use wells_test_harness::{
    FakeApp, FakeHttpServer, FakeRelease, FakeResponse, TestSandbox, installed_version,
    is_process_alive, write_fake_codesign,
};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

struct Fx {
    sandbox: TestSandbox,
    fake_bin: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let fake_bin = sandbox.root_dir().join("fake-bin");
        write_fake_codesign(&fake_bin).expect("codesign");
        let fx = Self { sandbox, fake_bin };
        for dir in [fx.apps(), fx.config(), fx.home()] {
            fs::create_dir_all(dir).expect("dir");
        }
        fs::write(
            fx.config().join("preferences.json"),
            r#"{"version":1,"preferences":{"font_size_px":15}}"#,
        )
        .expect("prefs");
        fs::write(fx.config().join("keymap.json"), "{}").expect("keymap");
        fx
    }

    fn apps(&self) -> PathBuf {
        self.sandbox.root_dir().join("Applications")
    }

    fn app(&self) -> PathBuf {
        self.apps().join("Wells.app")
    }

    fn config(&self) -> PathBuf {
        self.sandbox.root_dir().join("config")
    }

    fn home(&self) -> PathBuf {
        self.sandbox.root_dir().join("home")
    }

    fn release_dir(&self, name: &str) -> PathBuf {
        let dir = self.sandbox.root_dir().join(name);
        fs::create_dir_all(&dir).expect("release dir");
        dir
    }

    fn wells(&self, args: &[&str]) -> Output {
        self.sandbox
            .command(wells_bin())
            .env("PATH", format!("{}:/usr/bin:/bin", self.fake_bin.display()))
            .env("HOME", self.home())
            .env("WELLS_CONFIG_DIR", self.config())
            .env("WELLS_APP_DIR", self.apps())
            .env(
                "WELLS_PREFERENCES_PATH",
                self.config().join("preferences.json"),
            )
            .args(args)
            .output()
            .expect("run wells")
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        if !args.contains(&"--json") {
            args.push("--json");
        }
        let out = self.wells(&args);
        assert!(
            out.status.success(),
            "wells {args:?} failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("json output")
    }

    fn user_files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        for root in [self.config(), self.home()] {
            collect(&root, &mut files);
        }
        files.remove(&self.config().join("update.json"));
        files
    }

    fn installed(&self) -> Option<String> {
        installed_version(&self.app())
    }
}

fn collect(dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, files);
        } else {
            files.insert(path.clone(), fs::read(&path).expect("read"));
        }
    }
}

fn no_staging_left(apps: &Path) -> bool {
    fs::read_dir(apps).expect("apps").flatten().all(|entry| {
        !entry
            .file_name()
            .to_string_lossy()
            .starts_with(".wells-update")
    })
}

#[test]
fn a_local_package_installs_keeps_settings_and_rolls_back() {
    let fx = Fx::new();
    FakeApp::new("0.1.0", "aaa")
        .write(&fx.apps())
        .expect("installed");
    let dist = fx.release_dir("dist");
    FakeRelease::publish(&FakeApp::new("0.2.0", "bbb"), &dist, false).expect("release");
    let before = fx.user_files();
    let dist_arg = dist.to_str().expect("utf8");

    let check = fx.json(&["update", "check", "--package", dist_arg, "--json"]);
    assert_eq!(check["plan"], "available");
    assert_eq!(check["offered"], "0.2.0+bbb");
    assert_eq!(check["network_used"], false);
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));

    let applied = fx.json(&["update", "apply", "--package", dist_arg, "--json"]);
    assert_eq!(applied["plan"], "apply");
    assert_eq!(applied["installed"], "0.2.0+bbb");
    assert_eq!(applied["previous"], "0.1.0+aaa");
    assert_eq!(fx.installed().as_deref(), Some("0.2.0+bbb"));
    assert!(no_staging_left(&fx.apps()));

    let status = fx.json(&["update", "status", "--json"]);
    assert_eq!(status["install"]["previous"]["version"], "0.1.0+aaa");
    assert_eq!(status["install"]["last_check"]["plan"], "apply");

    let rolled = fx.json(&["update", "rollback", "--json"]);
    assert_eq!(rolled["installed"], "0.1.0+aaa");
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));
    let again = fx.json(&["update", "rollback", "--json"]);
    assert_eq!(again["installed"], "0.2.0+bbb");
    assert_eq!(fx.user_files(), before, "settings must be byte-identical");
}

#[test]
fn a_user_check_reaches_the_feed_with_background_checks_off_and_a_background_check_does_not() {
    let fx = Fx::new();
    FakeApp::new("0.1.0", "aaa")
        .write(&fx.apps())
        .expect("installed");
    let release = FakeRelease::publish(
        &FakeApp::new("0.2.0", "bbb"),
        &fx.release_dir("feed"),
        false,
    )
    .expect("release");
    let server = serve(&release);
    let feed = format!("{}/wells/", server.base_url());
    let policy = fx.json(&["update", "policy", "--feed", &feed, "--network", "off"]);
    assert_eq!(policy["mode"], "notify");
    assert_eq!(policy["background_checks"], false);

    let background = fx.json(&["update", "auto", "--json"]);
    assert_eq!(background["plan"], "stay");
    assert_eq!(background["network_used"], false);
    fx.json(&["update", "policy", "--mode", "manual", "--network", "on"]);
    let manual = fx.json(&["update", "auto", "--json"]);
    assert_eq!(manual["plan"], "stay");
    assert!(
        server.requests().is_empty(),
        "no background request may reach the feed"
    );

    fx.json(&["update", "policy", "--network", "off"]);
    let checked = fx.json(&["update", "check", "--json"]);
    assert_eq!(checked["plan"], "available");
    assert_eq!(checked["network_used"], true);
    assert_eq!(paths(&server), ["/wells/wells-update.json"]);
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));

    let applied = fx.json(&["update", "apply", "--json"]);
    assert_eq!(
        applied["plan"], "apply",
        "a manual install accepts ad hoc builds"
    );
    assert_eq!(fx.installed().as_deref(), Some("0.2.0+bbb"));
    assert_eq!(
        paths(&server)[1..],
        [
            "/wells/wells-update.json",
            "/wells/Wells-0.2.0-macos-arm64.zip"
        ]
    );
}

#[test]
fn notify_announces_and_automatic_installs_only_a_verified_publisher() {
    let fx = Fx::new();
    FakeApp::new("0.1.0", "aaa")
        .write(&fx.apps())
        .expect("installed");
    let adhoc = FakeRelease::publish(
        &FakeApp::new("0.2.0", "bbb"),
        &fx.release_dir("adhoc"),
        false,
    )
    .expect("release");
    let server = serve(&adhoc);
    let feed = format!("{}/wells/wells-update.json", server.base_url());
    fx.json(&[
        "update",
        "policy",
        "--feed",
        &feed,
        "--network",
        "on",
        "--mode",
        "notify",
    ]);

    let notified = fx.json(&["update", "auto", "--json"]);
    assert_eq!(notified["plan"], "notify_only");
    assert_eq!(paths(&server), ["/wells/wells-update.json"]);

    fx.json(&["update", "policy", "--mode", "automatic", "--json"]);
    let unverified = fx.json(&["update", "auto", "--json"]);
    assert_eq!(
        unverified["plan"], "notify_only",
        "ad-hoc builds are never auto-installed"
    );
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));
    drop(server);

    fs::remove_dir_all(fx.app()).expect("reset app");
    FakeApp::new("0.1.0", "aaa")
        .team("TEAM123456")
        .write(&fx.apps())
        .expect("signed");
    let signed = FakeRelease::publish(
        &FakeApp::new("0.3.0", "ccc").team("TEAM123456"),
        &fx.release_dir("signed"),
        false,
    )
    .expect("release");
    let server = serve(&signed);
    let feed = format!("{}/wells/", server.base_url());
    fx.json(&["update", "policy", "--feed", &feed]);
    let applied = fx.json(&["update", "auto", "--json"]);
    assert_eq!(applied["plan"], "apply");
    assert_eq!(fx.installed().as_deref(), Some("0.3.0+ccc"));
    assert_eq!(
        paths(&server),
        [
            "/wells/wells-update.json",
            "/wells/Wells-0.3.0-macos-arm64.zip"
        ]
    );
    assert!(
        fx.sandbox
            .root_dir()
            .join("st/updates/previous/Wells.app")
            .is_dir()
    );
}

#[test]
fn automatic_waits_for_running_sessions_and_a_manual_install_leaves_them_running() {
    let mut fx = Fx::new();
    FakeApp::new("0.1.0", "aaa")
        .team("TEAM123456")
        .write(&fx.apps())
        .expect("installed");
    let dist = fx.release_dir("dist");
    FakeRelease::publish(
        &FakeApp::new("0.2.0", "bbb").team("TEAM123456"),
        &dist,
        false,
    )
    .expect("release");
    let pid = fx.sandbox.start_wells_daemon(wells_bin()).expect("daemon");
    fx.sandbox
        .run_wells_ok(
            wells_bin(),
            &[
                "run", "--bg", "--name", "busy", "--", "/bin/sh", "-c", "sleep 30",
            ],
        )
        .expect("session");
    let dist_arg = dist.to_str().expect("utf8");
    fx.json(&[
        "update",
        "policy",
        "--mode",
        "automatic",
        "--feed",
        dist_arg,
    ]);

    let deferred = fx.json(&["update", "auto", "--json"]);
    assert_eq!(deferred["plan"], "defer_while_busy");
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));

    let applied = fx.json(&["update", "apply", "--json"]);
    assert_eq!(applied["plan"], "apply");
    assert_eq!(fx.installed().as_deref(), Some("0.2.0+bbb"));
    assert!(is_process_alive(pid), "the daemon keeps running");
    let status = fx.json(&["update", "status", "--json"]);
    assert_eq!(status["daemon"]["running_session_count"], 1);
    assert_eq!(status["daemon"]["paired_with_cli"], true);
    fx.sandbox
        .run_wells_ok(wells_bin(), &["kill", "busy"])
        .expect("kill");
    fx.sandbox.stop_wells_daemon(wells_bin()).expect("stop");
}

#[test]
fn bad_checksums_broken_bundles_and_unsigned_apps_change_nothing() {
    let fx = Fx::new();
    FakeApp::new("0.1.0", "aaa")
        .write(&fx.apps())
        .expect("installed");
    let cases = [
        ("sum", FakeApp::new("0.2.0", "bbb"), true, "refuse"),
        (
            "unsigned",
            FakeApp {
                signed: false,
                ..FakeApp::new("0.2.0", "bbb")
            },
            false,
            "refuse",
        ),
        ("older", FakeApp::new("0.0.9", "bbb"), false, "refuse"),
    ];
    for (name, app, bad_sum, plan) in cases {
        let dir = fx.release_dir(name);
        FakeRelease::publish(&app, &dir, bad_sum).expect("release");
        let out = fx.wells(&[
            "update",
            "apply",
            "--package",
            dir.to_str().unwrap(),
            "--json",
        ]);
        assert!(!out.status.success(), "{name}");
        let value: Value = serde_json::from_slice(&out.stdout).expect("json");
        assert_eq!(value["plan"], plan, "{name}");
    }
    let broken = fx.release_dir("broken");
    let app = FakeApp {
        cli_works: false,
        ..FakeApp::new("0.2.0", "bbb")
    };
    FakeRelease::publish(&app, &broken, false).expect("release");
    let out = fx.wells(&["update", "apply", "--package", broken.to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("--version failed"));
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));
    assert!(no_staging_left(&fx.apps()));
    assert!(
        !fx.sandbox
            .root_dir()
            .join("st/updates/previous/Wells.app")
            .exists()
    );
}

#[test]
fn a_failed_cli_swap_restores_the_previous_app() {
    let fx = Fx::new();
    FakeApp::new("0.1.0", "aaa")
        .write(&fx.apps())
        .expect("installed");
    let locked = fx.sandbox.root_dir().join("locked");
    fs::create_dir_all(&locked).expect("dir");
    let cli = locked.join("wells");
    fs::copy(fx.app().join("Contents/MacOS/wells"), &cli).expect("cli");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("chmod");
    let dist = fx.release_dir("dist");
    FakeRelease::publish(&FakeApp::new("0.2.0", "bbb"), &dist, false).expect("release");
    fx.json(&["update", "policy", "--cli-path", cli.to_str().unwrap()]);

    let out = fx.wells(&["update", "apply", "--package", dist.to_str().unwrap()]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("chmod back");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("the previous app was restored"));
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));
    assert_eq!(installed_cli(&cli).as_deref(), Some("0.1.0+aaa"));

    fx.json(&["update", "policy", "--no-cli-path"]);
    let rebuild = fx.release_dir("rebuild");
    FakeRelease::publish(&FakeApp::new("0.1.0", "ccc"), &rebuild, false).expect("release");
    let same = fx.json(&[
        "update",
        "apply",
        "--package",
        rebuild.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(same["plan"], "stay");
    let forced = fx.json(&[
        "update",
        "apply",
        "--package",
        rebuild.to_str().unwrap(),
        "--rebuild",
        "--json",
    ]);
    assert_eq!(forced["installed"], "0.1.0+ccc");
}

#[test]
fn a_bundle_path_with_a_paired_cli_updates_both_and_rollback_restores_both() {
    let fx = Fx::new();
    FakeApp::new("0.1.0", "aaa")
        .write(&fx.apps())
        .expect("installed");
    let cli = fx.sandbox.root_dir().join("cli-bin/wells");
    fs::create_dir_all(cli.parent().unwrap()).expect("dir");
    fs::copy(fx.app().join("Contents/MacOS/wells"), &cli).expect("cli");
    let built = fx.release_dir("target");
    let bundle = FakeApp::new("0.1.0", "ddd").write(&built).expect("bundle");
    fx.json(&["update", "policy", "--cli-path", cli.to_str().unwrap()]);

    let applied = fx.json(&[
        "update",
        "apply",
        "--package",
        bundle.to_str().unwrap(),
        "--rebuild",
        "--json",
    ]);
    assert_eq!(applied["cli_updated"], true);
    assert_eq!(installed_cli(&cli).as_deref(), Some("0.1.0+ddd"));
    assert!(bundle.is_dir(), "the source bundle is copied, not moved");
    fx.json(&["update", "rollback", "--json"]);
    assert_eq!(fx.installed().as_deref(), Some("0.1.0+aaa"));
    assert_eq!(installed_cli(&cli).as_deref(), Some("0.1.0+aaa"));
}

#[test]
fn bad_feeds_are_rejected_before_anything_is_saved() {
    let fx = Fx::new();
    for feed in [
        "http://example.com/feed",
        "relative/dist",
        "ftp://example.com/x",
    ] {
        let out = fx.wells(&["update", "policy", "--feed", feed]);
        assert!(!out.status.success(), "{feed}");
    }
    assert!(!fx.config().join("update.json").exists());
    let defaults = fx.json(&["update", "policy", "--json"]);
    assert_eq!(defaults["mode"], "notify");
    assert_eq!(defaults["allow_network"], true);
    assert_eq!(defaults["background_checks"], true);
    assert_eq!(defaults["default_feed"], true);
    assert_eq!(
        defaults["effective_feed"],
        "https://github.com/enchang1017/wells/releases/latest/download/wells-update.json"
    );
    assert!(!fx.config().join("update.json").exists());
    fx.json(&["update", "policy", "--feed", "/opt/wells/dist"]);
    let reset = fx.json(&["update", "policy", "--no-feed", "--json"]);
    assert_eq!(reset["feed"], Value::Null);
    assert_eq!(reset["default_feed"], true);
    let no_copy = fx.wells(&["update", "rollback"]);
    assert!(String::from_utf8_lossy(&no_copy.stderr).contains("no previous app"));
}

fn installed_cli(cli: &Path) -> Option<String> {
    let out = std::process::Command::new(cli)
        .arg("--version")
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .strip_prefix("wells ")
        .map(str::to_owned)
}

fn serve(release: &FakeRelease) -> FakeHttpServer {
    let manifest = release.manifest_bytes().expect("manifest");
    let archive = release.archive_bytes().expect("archive");
    let archive_path = format!("/wells/{}", release.archive);
    FakeHttpServer::start(move |request| match request.path() {
        "/wells/wells-update.json" => FakeResponse::bytes(200, manifest.clone()),
        path if path == archive_path => FakeResponse::bytes(200, archive.clone()),
        _ => FakeResponse::json(404, "{}"),
    })
    .expect("server")
}

fn paths(server: &FakeHttpServer) -> Vec<String> {
    server
        .requests()
        .iter()
        .map(|request| request.path().to_owned())
        .collect()
}
