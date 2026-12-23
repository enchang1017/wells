use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tokio::sync::watch;
use wells_core::remote_install::{
    InstallError, InstallHeader, InstallMode, InstallOptions, LocalBinary, Transfer,
    inspect_local_binary, install_binary, record_install, run_install_step,
};
use wells_core::{
    BINARY_VERSION, MachineConfig, MachineRegistry, RuntimePaths, machines_registry_path,
    pid_path_for_socket,
};
use wells_test_harness::{FakeSsh, TestSandbox};

struct Remote {
    sandbox: TestSandbox,
    ssh: FakeSsh,
    home: PathBuf,
    socket: PathBuf,
}

fn remote() -> Remote {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("remote-home");
    let socket = sandbox.root_dir().join("r.sock");
    let socket_text = socket.to_string_lossy().into_owned();
    let ssh = FakeSsh::write_with_env(
        &sandbox.root_dir().join("bin"),
        &home,
        &[("WELLS_SOCKET", &socket_text)],
    )
    .expect("fake ssh");
    Remote {
        sandbox,
        ssh,
        home,
        socket,
    }
}

fn machine(remote: &Remote, user: &str) -> MachineConfig {
    let mut config = MachineConfig::new(
        format!("{user}@lab.internal"),
        Some("lab"),
        None,
        None,
        remote.sandbox.root_dir().join("m-lab.sock"),
    )
    .expect("config");
    config.ssh_bin = Some(remote.ssh.bin.to_string_lossy().into_owned());
    config
}

fn fake_wells(remote: &Remote, name: &str, flavor: &str) -> LocalBinary {
    let dir = remote.sandbox.root_dir().join("local");
    fs::create_dir_all(&dir).expect("dir");
    let path = dir.join(name);
    let body = format!(
        "#!/bin/sh\n# {flavor}\ncase \"$1\" in\n  --version) echo \"wells {BINARY_VERSION}\" ;;\n  server) echo \"$2 {flavor}\" >> \"$HOME/daemon.log\" ;;\nesac\n"
    );
    fs::write(&path, body).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    inspect_local_binary(&path).expect("inspect")
}

fn options(mode: InstallMode) -> InstallOptions {
    InstallOptions::new(mode)
}

fn bin_dir(remote: &Remote) -> PathBuf {
    remote.home.join(".local/bin")
}

fn leftovers(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".wells-"))
                .collect()
        })
        .unwrap_or_default()
}

fn daemon_log(remote: &Remote) -> String {
    fs::read_to_string(remote.home.join("daemon.log")).unwrap_or_default()
}

async fn install(
    config: &MachineConfig,
    binary: &LocalBinary,
    mode: InstallMode,
) -> Result<(wells_core::remote_install::InstalledPaths, Transfer), InstallError> {
    let (_tx, rx) = watch::channel(false);
    install_binary(config, binary, &options(mode), &|_| {}, rx).await
}

#[tokio::test]
async fn fresh_install_places_a_verified_binary_and_starts_the_daemon() {
    let remote = remote();
    let config = machine(&remote, "dev");
    let binary = fake_wells(&remote, "wells", "v1");
    let (installed, transfer) = install(&config, &binary, InstallMode::Start)
        .await
        .expect("install");

    assert_eq!(transfer, Transfer::Upload);
    let dest = bin_dir(&remote).join("wells");
    assert_eq!(fs::read(&dest).unwrap(), fs::read(&binary.path).unwrap());
    assert_eq!(
        fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(leftovers(&bin_dir(&remote)).is_empty());
    assert_eq!(daemon_log(&remote), "start v1\n");
    assert_eq!(installed.remote_socket, remote.socket.to_string_lossy());
    assert!(installed.remote_bin.ends_with("/.local/bin/wells"));

    let calls = remote.ssh.calls();
    assert_eq!(calls.len(), 2, "one probe, one install");
    for call in &calls {
        let joined = call.join(" ");
        assert!(joined.contains("StrictHostKeyChecking=yes"));
        assert!(
            !joined.contains(&binary.sha256),
            "checksum travels over stdin"
        );
        assert!(!joined.contains(&*binary.path.to_string_lossy()));
    }
}

#[tokio::test]
async fn recording_an_install_points_the_registry_at_the_remote_binary_and_socket() {
    let remote = remote();
    let config = machine(&remote, "dev");
    let paths = RuntimePaths {
        socket_path: remote.sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(remote.sandbox.socket_path()),
        state_dir: remote.sandbox.state_dir().to_path_buf(),
        log_dir: remote.sandbox.log_dir().to_path_buf(),
    };
    let mut registry = MachineRegistry::new();
    registry.add(config.clone()).expect("add");
    registry
        .save_atomic(&machines_registry_path(&paths))
        .expect("save");
    let binary = fake_wells(&remote, "wells", "v1");
    let (installed, _) = install(&config, &binary, InstallMode::Start)
        .await
        .expect("install");

    let updated = record_install(&paths, "lab", &installed).expect("record");
    let reloaded = MachineRegistry::load(&machines_registry_path(&paths)).expect("load");
    let stored = reloaded.get("lab").expect("lab");
    assert_eq!(stored, &updated);
    assert_eq!(stored.remote_socket, remote.socket.to_string_lossy());
    assert_eq!(stored.remote_wells_program(), installed.remote_bin);
    assert_eq!(stored.ssh_bin, config.ssh_bin);
}

#[tokio::test]
async fn checksum_mismatch_leaves_no_file_behind() {
    let remote = remote();
    let config = machine(&remote, "dev");
    let real = fake_wells(&remote, "wells", "v1");
    let tampered = LocalBinary {
        sha256: "f".repeat(64),
        ..real
    };
    let err = install(&config, &tampered, InstallMode::Start)
        .await
        .expect_err("mismatch");
    assert_eq!(err, InstallError::ChecksumMismatch);
    assert!(!bin_dir(&remote).join("wells").exists());
    assert!(leftovers(&bin_dir(&remote)).is_empty());
    assert_eq!(daemon_log(&remote), "", "nothing was started");
}

#[tokio::test]
async fn a_cut_off_upload_is_reported_and_discarded() {
    let remote = remote();
    let config = machine(&remote, "dev");
    let binary = fake_wells(&remote, "wells", "v1");
    let header = InstallHeader {
        sha256: binary.sha256.clone(),
        size: binary.size + 10,
        mode: InstallMode::Start,
        transfer: Transfer::Upload,
    };
    let (_tx, rx) = watch::channel(false);
    let err = run_install_step(
        &config,
        &header,
        &binary.path,
        &options(InstallMode::Start),
        rx,
    )
    .await
    .expect_err("short");
    assert_eq!(err, InstallError::TransferIncomplete);
    assert!(!bin_dir(&remote).join("wells").exists());
    assert!(leftovers(&bin_dir(&remote)).is_empty());
}

#[tokio::test]
async fn linux_and_intel_machines_are_refused_before_anything_is_copied() {
    let remote = remote();
    let binary = fake_wells(&remote, "wells", "v1");
    for (user, os, arch) in [("linux", "Linux", "x86_64"), ("intel", "Darwin", "x86_64")] {
        let err = install(&machine(&remote, user), &binary, InstallMode::Start)
            .await
            .expect_err("refused");
        assert_eq!(
            err,
            InstallError::UnsupportedPlatform {
                os: os.into(),
                arch: arch.into()
            }
        );
    }
    assert_eq!(remote.ssh.calls().len(), 2, "only the probes ran");
    assert!(!remote.home.join(".local").exists());

    let header = InstallHeader {
        sha256: binary.sha256.clone(),
        size: binary.size,
        mode: InstallMode::Start,
        transfer: Transfer::Upload,
    };
    let (_tx, rx) = watch::channel(false);
    let direct = run_install_step(
        &machine(&remote, "linux"),
        &header,
        &binary.path,
        &options(InstallMode::Start),
        rx,
    )
    .await
    .expect_err("script refuses too");
    assert!(matches!(direct, InstallError::UnsupportedPlatform { ref os, .. } if os == "Linux"));
    assert!(!remote.home.join(".local").exists());
}

#[tokio::test]
async fn reinstalling_replaces_the_binary_atomically_and_skips_identical_uploads() {
    let remote = remote();
    let config = machine(&remote, "dev");
    let v1 = fake_wells(&remote, "wells-v1", "v1");
    install(&config, &v1, InstallMode::Start).await.expect("v1");
    let dest = bin_dir(&remote).join("wells");
    let first_inode = fs::metadata(&dest).unwrap().ino();

    let v2 = fake_wells(&remote, "wells-v2", "v2");
    let (_, transfer) = install(&config, &v2, InstallMode::Restart)
        .await
        .expect("v2");
    assert_eq!(transfer, Transfer::Upload);
    assert_ne!(
        fs::metadata(&dest).unwrap().ino(),
        first_inode,
        "renamed over"
    );
    assert_eq!(fs::read(&dest).unwrap(), fs::read(&v2.path).unwrap());
    assert!(leftovers(&bin_dir(&remote)).is_empty());
    assert_eq!(daemon_log(&remote), "start v1\nstop v2\nstart v2\n");

    let inode = fs::metadata(&dest).unwrap().ino();
    let (_, again) = install(&config, &v2, InstallMode::Start)
        .await
        .expect("same");
    assert_eq!(again, Transfer::Keep);
    assert_eq!(fs::metadata(&dest).unwrap().ino(), inode, "untouched");
}
