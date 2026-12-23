use std::fs;

use wells_core::{RuntimePaths, parse_ssh_config, pid_path_for_socket};
use wells_test_harness::TestSandbox;

use super::*;

fn paths(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

fn form(host: &str, user: &str, port: &str, alias: &str) -> AddMachineForm {
    AddMachineForm {
        host: host.into(),
        user: user.into(),
        port: port.into(),
        alias: alias.into(),
    }
}

#[test]
fn destination_combines_user_and_host_once() {
    assert_eq!(
        form("gpu.lab", "dev", "", "").destination().as_deref(),
        Ok("dev@gpu.lab")
    );
    assert_eq!(
        form("dev@gpu.lab", "", "", "").destination().as_deref(),
        Ok("dev@gpu.lab")
    );
    assert!(form("dev@gpu.lab", "ops", "", "").destination().is_err());
    assert!(form("  ", "dev", "", "").destination().is_err());
}

#[test]
fn port_must_be_a_valid_tcp_port() {
    assert_eq!(form("h", "", "", "").port(), Ok(None));
    assert_eq!(form("h", "", " 2222 ", "").port(), Ok(Some(2222)));
    for bad in ["0", "65536", "ssh", "-1"] {
        assert!(form("h", "", bad, "").port().is_err(), "{bad}");
    }
}

#[test]
fn alias_defaults_from_host_and_ip_addresses_stay_readable() {
    assert_eq!(
        form("gpu-01.lab.example", "dev", "", "").alias().as_deref(),
        Ok("gpu-01")
    );
    assert_eq!(
        form("192.168.1.20", "", "", "").alias().as_deref(),
        Ok("ip-192-168-1-20")
    );
    assert_eq!(
        form("h", "", "", "Build_Box").alias().as_deref(),
        Ok("build_box")
    );
    assert!(form("h", "", "", "local").alias().is_err());
    assert!(form("h", "", "", "bad alias").alias().is_err());
}

#[test]
fn rejects_hosts_that_could_become_ssh_options() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let paths = paths(&sandbox);
    for host in ["-oProxyCommand=evil", "a b", "gpu\nlab"] {
        assert!(
            form(host, "", "", "x").to_config(&paths).is_err(),
            "{host:?}"
        );
    }
    assert!(form("gpu", "-evil", "", "x").to_config(&paths).is_err());
}

#[test]
fn adding_registers_once_and_rejects_duplicates() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let paths = paths(&sandbox);
    let added = add_from_form(&paths, &form("10.0.0.5", "ci", "2222", "")).expect("added");
    assert_eq!(added.alias, "ip-10-0-0-5");
    assert_eq!(added.host, "ci@10.0.0.5");
    assert_eq!(added.port, Some(2222));
    let listed = load_registered(&paths).expect("list");
    assert_eq!(listed.len(), 1);
    let again = add_from_form(&paths, &form("10.0.0.5", "ci", "2222", ""));
    assert!(again.is_err());
    assert_eq!(load_registered(&paths).expect("list").len(), 1);
}

#[test]
fn import_rename_and_remove_follow_the_cli_rules() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let paths = paths(&sandbox);
    let hosts = parse_ssh_config("Host gpu\n  HostName gpu.lab\n  User dev\n  ProxyJump bastion\n");
    let imported = import_ssh_host(&paths, &hosts[0]).expect("imported");
    assert_eq!(imported.alias, "gpu");
    assert_eq!(imported.extra_ssh_args, ["-J", "bastion"]);
    let renamed = rename_machine(&paths, "gpu", "trainer").expect("renamed");
    assert_eq!(renamed.new_config.alias, "trainer");
    assert!(renamed.local_socket_changed);
    assert!(rename_machine(&paths, "trainer", "local").is_err());
    let removed = remove_machine(&paths, "trainer").expect("removed");
    assert_eq!(removed.host, "dev@gpu.lab");
    assert!(load_registered(&paths).expect("list").is_empty());
    assert!(remove_machine(&paths, "trainer").is_err());
}

#[test]
fn discovery_reads_only_the_given_config() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let config = sandbox.root_dir().join("ssh_config");
    fs::write(&config, "Host box\n  HostName box.lab\n").expect("write");
    let hosts = discover_hosts(Some(&config)).expect("hosts");
    assert_eq!(hosts.len(), 1);
    assert!(discover_hosts(None).expect("none").is_empty());
    assert!(
        discover_hosts(Some(&sandbox.root_dir().join("missing")))
            .expect("missing")
            .is_empty()
    );
}
