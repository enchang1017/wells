use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::sync::watch;
use wells_core::dir_listing::{DirListError, build_remote_list_spec, list_remote_dirs};
use wells_core::{MachineConfig, SshFailureKind};
use wells_test_harness::{FakeSsh, TestSandbox, is_process_alive, wait_until_blocking};

const HOSTILE: &str = "it's $(touch pwned) `id` ; x";

struct Remote {
    sandbox: TestSandbox,
    ssh: FakeSsh,
    home: PathBuf,
}

fn remote() -> Remote {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("remote-home");
    for dir in ["src/wells", "data", ".config", HOSTILE] {
        fs::create_dir_all(home.join(dir)).expect("dir");
    }
    fs::write(home.join("notes.txt"), "").expect("file");
    let ssh = FakeSsh::write(&sandbox.root_dir().join("bin"), &home).expect("fake ssh");
    Remote { sandbox, ssh, home }
}

fn machine(remote: &Remote, user: &str) -> MachineConfig {
    let mut config = MachineConfig::new(
        format!("{user}@lab.internal"),
        Some("lab"),
        Some(2222),
        None,
        remote.sandbox.root_dir().join("m-lab.sock"),
    )
    .expect("config");
    config.ssh_bin = Some(remote.ssh.bin.to_string_lossy().into_owned());
    config.extra_ssh_args = vec!["-J".to_owned(), "bastion".to_owned()];
    config
}

async fn list(
    config: &MachineConfig,
    path: &str,
    timeout: Duration,
) -> Result<Vec<String>, DirListError> {
    let spec = build_remote_list_spec(config, 5).expect("spec");
    let (_tx, rx) = watch::channel(false);
    list_remote_dirs(&spec, path, timeout, rx)
        .await
        .map(|l| l.entries)
}

#[tokio::test]
async fn lists_the_remote_home_then_nested_folders_through_stdin() {
    let remote = remote();
    let config = machine(&remote, "dev");
    let spec = build_remote_list_spec(&config, 5).expect("spec");
    let (_tx, rx) = watch::channel(false);
    let home = list_remote_dirs(&spec, "", Duration::from_secs(10), rx)
        .await
        .expect("home");
    assert_eq!(
        home.dir,
        remote.home.canonicalize().expect("canon").to_string_lossy()
    );
    assert_eq!(home.entries, [".config", "data", HOSTILE, "src"]);

    let nested = format!("{}/src", home.dir);
    assert_eq!(
        list(&config, &nested, Duration::from_secs(10))
            .await
            .expect("src"),
        ["wells"]
    );

    let call = &remote.ssh.calls()[0];
    let joined = call.join(" ");
    for flag in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "ConnectTimeout=5",
        "-p 2222",
        "-J bastion",
    ] {
        assert!(joined.contains(flag), "{flag} missing from {joined}");
    }
    assert!(!joined.contains("StrictHostKeyChecking=no"));
    let all_args: String = remote.ssh.calls().concat().join(" ");
    assert!(
        !all_args.contains("/src"),
        "paths never reach argv: {all_args}"
    );
}

#[tokio::test]
async fn hostile_folder_names_are_listed_and_never_executed() {
    let remote = remote();
    let config = machine(&remote, "dev");
    let home = remote.home.canonicalize().expect("canon");
    let hostile = format!("{}/{HOSTILE}", home.display());
    fs::create_dir_all(home.join(HOSTILE).join("inside")).expect("dir");
    let entries = list(&config, &hostile, Duration::from_secs(10))
        .await
        .expect("hostile");
    assert_eq!(entries, ["inside"]);
    assert!(!home.join("pwned").exists());
    assert!(!home.join(HOSTILE).join("pwned").exists());
    assert!(!remote.sandbox.root_dir().join("pwned").exists());
}

#[tokio::test]
async fn missing_folders_and_ssh_failures_are_classified() {
    let remote = remote();
    let missing = list(
        &machine(&remote, "dev"),
        "/definitely/not/here",
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(
        missing,
        Err(DirListError::NotADirectory(
            "/definitely/not/here".to_owned()
        ))
    );
    let auth = list(&machine(&remote, "auth"), "", Duration::from_secs(10)).await;
    assert!(
        matches!(
            auth,
            Err(DirListError::Ssh(SshFailureKind::AuthRequired { .. }))
        ),
        "{auth:?}"
    );
    let offline = list(&machine(&remote, "offline"), "", Duration::from_secs(10)).await;
    assert!(
        matches!(
            offline,
            Err(DirListError::Ssh(SshFailureKind::Offline { .. }))
        ),
        "{offline:?}"
    );
    let relative = list(&machine(&remote, "dev"), "src", Duration::from_secs(10)).await;
    assert!(matches!(relative, Err(DirListError::InvalidPath(_))));
}

#[tokio::test]
async fn a_hung_connection_times_out_without_leaving_ssh_behind() {
    let remote = remote();
    let started = Instant::now();
    let result = list(&machine(&remote, "hang"), "", Duration::from_millis(800)).await;
    assert!(
        matches!(
            result,
            Err(DirListError::Ssh(SshFailureKind::Timeout { .. }))
        ),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid = remote.ssh.hang_pid().expect("fake ssh wrote its pid");
    wait_until_blocking(Duration::from_secs(3), "hung ssh is gone", || {
        !is_process_alive(pid)
    })
    .expect("no orphan ssh");
}
