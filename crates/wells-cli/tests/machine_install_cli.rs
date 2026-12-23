use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use wells_core::{
    ENV_WELLS_SSH_BIN, MachineRegistry, RuntimePaths, machines_registry_path, pid_path_for_socket,
};
use wells_test_harness::{FakeSsh, TestSandbox};

fn wells_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wells"))
}

struct Lab {
    sandbox: TestSandbox,
    ssh: FakeSsh,
    home: PathBuf,
    socket: PathBuf,
}

fn lab() -> Lab {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("rh");
    let socket = sandbox.root_dir().join("r.sock");
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let env = [
        ("WELLS_SOCKET", text(&socket)),
        ("WELLS_STATE_DIR", text(&home.join("st"))),
        ("WELLS_LOG_DIR", text(&home.join("lg"))),
        ("WELLS_DISABLE_NOTIFICATIONS", "1".to_owned()),
    ];
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let ssh =
        FakeSsh::write_with_env(&sandbox.root_dir().join("bin"), &home, &pairs).expect("fake ssh");
    Lab {
        sandbox,
        ssh,
        home,
        socket,
    }
}

fn wells(lab: &Lab, args: &[&str]) -> Output {
    lab.sandbox
        .command(wells_bin())
        .env(ENV_WELLS_SSH_BIN, &lab.ssh.bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run wells")
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
        panic!(
            "bad JSON ({err}): stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn local_paths(lab: &Lab) -> RuntimePaths {
    RuntimePaths {
        socket_path: lab.sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(lab.sandbox.socket_path()),
        state_dir: lab.sandbox.state_dir().to_path_buf(),
        log_dir: lab.sandbox.log_dir().to_path_buf(),
    }
}

fn remote_pid(lab: &Lab) -> u32 {
    fs::read_to_string(pid_path_for_socket(&lab.socket))
        .expect("remote pid file")
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
        .expect("pid")
}

fn stop_remote(lab: &Lab) {
    let out = Command::new(lab.home.join(".local/bin/wells"))
        .envs(lab.sandbox.env_vars())
        .env("WELLS_SOCKET", &lab.socket)
        .args(["server", "stop"])
        .output()
        .expect("stop remote daemon");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn register(lab: &Lab) {
    let socket = lab.socket.to_string_lossy().into_owned();
    let out = wells(
        lab,
        &[
            "machine",
            "add",
            "dev@lab.internal",
            "--name",
            "lab",
            "--local-socket",
            &socket,
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn install_and_check(lab: &mut Lab) {
    let refused = wells(lab, &["machine", "install", "lab", "--json"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
    assert!(lab.ssh.calls().is_empty(), "no confirmation, no ssh");

    let out = wells(lab, &["machine", "install", "lab", "--yes", "--json"]);
    let report = json(&out);
    lab.sandbox.track_pgid(remote_pid(lab));
    assert!(out.status.success(), "{report:#}");
    assert_eq!(report["verified"], true);
    assert_eq!(report["uploaded"], true);
    assert_eq!(report["compatibility"]["status"], "compatible");
    assert_eq!(report["destination"], "~/.local/bin/wells");
    let installed = lab.home.join(".local/bin/wells");
    assert_eq!(
        fs::read(&installed).unwrap(),
        fs::read(wells_bin()).unwrap()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Checking the machine"), "{stderr}");

    let registry =
        MachineRegistry::load(&machines_registry_path(&local_paths(lab))).expect("registry");
    let config = registry.get("lab").expect("lab");
    assert_eq!(config.remote_socket, lab.socket.to_string_lossy());
    let remote_bin = installed.canonicalize().unwrap();
    assert_eq!(
        Path::new(config.remote_wells_program())
            .canonicalize()
            .unwrap(),
        remote_bin
    );

    let check = wells(lab, &["machine", "check", "lab", "--json"]);
    assert_eq!(json(&check)["status"], "compatible");
}

#[test]
fn install_copies_this_build_starts_it_and_the_machine_checks_compatible() {
    let mut lab = lab();
    register(&lab);
    install_and_check(&mut lab);

    let calls = lab.ssh.calls();
    for call in &calls {
        let joined = call.join(" ");
        assert!(joined.contains("StrictHostKeyChecking=yes"), "{joined}");
        assert!(!joined.contains("sudo"));
    }
    stop_remote(&lab);
}

#[test]
fn upgrade_without_a_command_reuses_the_install_path() {
    let mut lab = lab();
    register(&lab);
    install_and_check(&mut lab);
    let first_pid = remote_pid(&lab);

    let same = wells(&lab, &["machine", "upgrade", "lab", "--json"]);
    assert!(same.status.success());
    assert_eq!(json(&same)["outcome"], "already_compatible");

    let dry = wells(&lab, &["machine", "upgrade", "lab", "--dry-run", "--json"]);
    let plan = json(&dry);
    assert_eq!(plan["mode"], "restart");
    assert_eq!(plan["destination"], "~/.local/bin/wells");

    let forced = wells(&lab, &["machine", "upgrade", "lab", "--force", "--json"]);
    let report = json(&forced);
    lab.sandbox.track_pgid(remote_pid(&lab));
    assert!(forced.status.success(), "{report:#}");
    assert_eq!(report["verified"], true);
    assert_eq!(report["uploaded"], false, "identical build is not re-sent");
    assert_ne!(remote_pid(&lab), first_pid, "daemon restarted");
    stop_remote(&lab);
}
