use std::fs;

use tokio::sync::watch;
use wells_app::machines::registry::{AddMachineForm, add_from_form, load_registered};
use wells_app::machines::{ListTarget, MachineOps, MachineState, SystemMachineOps};
use wells_core::{MachineConfig, RuntimePaths, pid_path_for_socket};
use wells_test_harness::{FakeSsh, TestSandbox};

fn paths(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

fn add(sandbox: &TestSandbox, ssh: &FakeSsh, user: &str) -> MachineConfig {
    let form = AddMachineForm {
        host: "lab.internal".to_owned(),
        user: user.to_owned(),
        port: "2200".to_owned(),
        alias: format!("lab-{user}"),
    };
    let mut config = add_from_form(&paths(sandbox), &form).expect("registered");
    config.ssh_bin = Some(ssh.bin.to_string_lossy().into_owned());
    config
}

fn classify(sandbox: &TestSandbox, config: &MachineConfig) -> Option<MachineState> {
    let report = SystemMachineOps::new(None)
        .login(&paths(sandbox), config)
        .expect("login ran");
    MachineState::from_login(&report.outcome, config)
}

#[test]
fn added_machines_are_classified_by_a_real_ssh_round_trip() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("remote-home");
    let ssh = FakeSsh::write(&sandbox.root_dir().join("bin"), &home).expect("fake ssh");

    assert_eq!(classify(&sandbox, &add(&sandbox, &ssh, "dev")), None);
    let auth = classify(&sandbox, &add(&sandbox, &ssh, "auth")).expect("auth");
    assert!(
        matches!(auth, MachineState::AuthRequired { .. }),
        "{auth:?}"
    );
    assert!(auth.detail().contains("ssh -p 2200 auth@lab.internal"));
    let unknown = classify(&sandbox, &add(&sandbox, &ssh, "newkey")).expect("unknown");
    assert!(
        matches!(unknown, MachineState::UnknownHostKey { .. }),
        "{unknown:?}"
    );
    let changed = classify(&sandbox, &add(&sandbox, &ssh, "changed")).expect("changed");
    assert!(
        matches!(changed, MachineState::HostKeyChanged { .. }),
        "{changed:?}"
    );
    let offline = classify(&sandbox, &add(&sandbox, &ssh, "offline")).expect("offline");
    assert!(
        matches!(offline, MachineState::Offline { .. }),
        "{offline:?}"
    );

    assert_eq!(
        load_registered(&paths(&sandbox)).expect("registry").len(),
        5
    );
    for call in ssh.calls() {
        let joined = call.join(" ");
        assert!(joined.contains("BatchMode=yes"), "{joined}");
        assert!(joined.contains("StrictHostKeyChecking=yes"), "{joined}");
    }
}

#[test]
fn the_app_lists_remote_folders_before_wells_is_installed_there() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("remote-home");
    fs::create_dir_all(home.join("projects/api")).expect("dir");
    let ssh = FakeSsh::write(&sandbox.root_dir().join("bin"), &home).expect("fake ssh");
    let config = add(&sandbox, &ssh, "dev");
    let ops = SystemMachineOps::new(None);
    let (_tx, rx) = watch::channel(false);
    let target = ListTarget::Remote(config);
    let listing = ops.list_dirs(&target, "", rx.clone()).expect("home");
    assert_eq!(listing.entries, ["projects"]);
    let nested = format!("{}/projects", listing.dir);
    assert_eq!(
        ops.list_dirs(&target, &nested, rx).expect("nested").entries,
        ["api"]
    );
}
