use std::path::PathBuf;

use super::*;
use crate::machine::MachineConfig;
use crate::machine_mgmt::build_ssh_exec_spec;

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn run(exit: Option<i32>, stderr: &str) -> RemoteRun {
    RemoteRun {
        exit_code: exit,
        signal: None,
        stdout: String::new(),
        stderr: stderr.to_owned(),
        timed_out: false,
        cancelled: false,
    }
}

fn header(transfer: Transfer) -> InstallHeader {
    InstallHeader {
        sha256: SHA.to_owned(),
        size: 4096,
        mode: InstallMode::Restart,
        transfer,
    }
}

#[test]
fn probe_output_reports_platform_home_and_existing_checksum() {
    let report = parse_probe_output(&format!(
        "motd noise\nWELLS-PLATFORM Darwin arm64\nWELLS-HOME /Users/dev\nWELLS-EXISTING {SHA}\n"
    ))
    .expect("probe");
    assert!(report.platform.is_supported());
    assert_eq!(report.home, "/Users/dev");
    assert_eq!(report.existing_sha256.as_deref(), Some(SHA));
    let fresh =
        parse_probe_output("WELLS-PLATFORM Darwin arm64\nWELLS-HOME /Users/dev\n").expect("fresh");
    assert_eq!(fresh.existing_sha256, None);
}

#[test]
fn non_arm64_macs_and_linux_are_refused_with_the_platform_named() {
    for (line, os, arch) in [
        ("Linux x86_64", "Linux", "x86_64"),
        ("Linux aarch64", "Linux", "aarch64"),
        ("Darwin x86_64", "Darwin", "x86_64"),
    ] {
        let report = parse_probe_output(&format!("WELLS-PLATFORM {line}\nWELLS-HOME /home/dev\n"))
            .expect("probe");
        let err = report.platform.require_supported().expect_err("refused");
        assert_eq!(
            err,
            InstallError::UnsupportedPlatform {
                os: os.into(),
                arch: arch.into()
            }
        );
        assert!(err.message().contains("Apple Silicon"), "{err}");
        assert_eq!(err.kind(), "unsupported_platform");
    }
}

#[test]
fn malformed_probe_output_is_rejected() {
    for bad in [
        "",
        "WELLS-HOME /Users/dev\n",
        "WELLS-PLATFORM Darwin\nWELLS-HOME /Users/dev\n",
        "WELLS-PLATFORM Darwin arm64 extra\nWELLS-HOME /Users/dev\n",
        "WELLS-PLATFORM Darwin arm64\nWELLS-HOME relative\n",
    ] {
        assert!(
            matches!(parse_probe_output(bad), Err(InstallError::Malformed(_))),
            "{bad:?}"
        );
    }
    let junk_sha = parse_probe_output(
        "WELLS-PLATFORM Darwin arm64\nWELLS-HOME /Users/dev\nWELLS-EXISTING $(id)\n",
    )
    .expect("probe");
    assert_eq!(junk_sha.existing_sha256, None);
}

#[test]
fn install_header_carries_only_validated_tokens() {
    assert_eq!(
        header(Transfer::Upload).encode().expect("header"),
        format!("WELLS-INSTALL 1 {SHA} 4096 restart upload\n")
    );
    let keep = InstallHeader {
        mode: InstallMode::Start,
        ..header(Transfer::Keep)
    };
    assert_eq!(
        keep.encode().expect("header"),
        format!("WELLS-INSTALL 1 {SHA} 4096 start keep\n")
    );
    for sha in [
        "",
        "ABCDEF",
        &SHA.to_uppercase(),
        &format!("{SHA} x"),
        "$(rm -rf ~)",
    ] {
        let bad = InstallHeader {
            sha256: sha.to_owned(),
            ..header(Transfer::Upload)
        };
        assert!(bad.encode().is_err(), "{sha:?}");
    }
}

#[test]
fn remote_commands_are_fixed_single_quoted_one_liners() {
    for command in [REMOTE_PROBE_COMMAND, REMOTE_INSTALL_COMMAND] {
        assert!(command.starts_with("sh -c '") && command.ends_with('\''));
        let body = &command["sh -c '".len()..command.len() - 1];
        assert!(!body.contains('\''), "no nested single quotes");
        assert!(!body.contains('!'), "csh history expansion");
        assert!(!body.contains('\n') && !body.contains('`'));
        assert!(!command.contains("sudo"));
    }
    for step in [
        "shasum -a 256",
        "mv -f",
        "chmod 755",
        "Darwin arm64",
        "trap c EXIT",
    ] {
        assert!(REMOTE_INSTALL_COMMAND.contains(step), "{step}");
    }
    assert!(REMOTE_INSTALL_COMMAND.contains("$HOME/.local/bin"));
}

#[test]
fn ssh_argv_holds_the_fixed_command_and_never_user_strings() {
    let mut config = MachineConfig::new(
        "dev@mac.example.com",
        Some("mac"),
        Some(2222),
        None,
        PathBuf::from("/tmp/w-x/m-mac.sock"),
    )
    .expect("config");
    config.extra_ssh_args = vec!["-J".into(), "bastion".into()];
    let spec = build_ssh_exec_spec(&config, false, 7, &[REMOTE_INSTALL_COMMAND]).expect("spec");
    let tail = &spec.args[spec.args.len() - 3..];
    assert_eq!(tail, ["--", "dev@mac.example.com", REMOTE_INSTALL_COMMAND]);
    let joined = spec.args.join(" ");
    for flag in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "-p 2222",
        "-J bastion",
    ] {
        assert!(joined.contains(flag), "{flag}");
    }
    assert!(!joined.contains("StrictHostKeyChecking=no"));
}

#[test]
fn install_output_records_binary_and_socket() {
    let installed = parse_install_output(
        "WELLS-INSTALLED /Users/dev/.local/bin/wells\nWELLS-SOCKET /tmp/wells-501/daemon.sock\n",
    )
    .expect("installed");
    assert_eq!(installed.remote_bin, "/Users/dev/.local/bin/wells");
    assert_eq!(installed.remote_socket, "/tmp/wells-501/daemon.sock");
    let spaced = parse_install_output(
        "WELLS-INSTALLED /Users/Jane Doe/.local/bin/wells\nWELLS-SOCKET /tmp/wells-501/daemon.sock\n",
    )
    .expect("spaced");
    assert_eq!(spaced.remote_bin, RELATIVE_REMOTE_BIN);
    for bad in [
        "WELLS-SOCKET /tmp/s.sock\n",
        "WELLS-INSTALLED /a/wells\n",
        "WELLS-INSTALLED /a/wells\nWELLS-SOCKET relative.sock\n",
        "WELLS-INSTALLED /a/wells\nWELLS-SOCKET /tmp/a:b.sock\n",
    ] {
        assert!(parse_install_output(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn remote_bin_must_be_a_plain_path() {
    for ok in [
        "/Users/dev/.local/bin/wells",
        RELATIVE_REMOTE_BIN,
        "/opt/w_1+2/wells-x",
    ] {
        assert!(is_safe_remote_bin(ok), "{ok}");
    }
    for bad in [
        "wells",
        "",
        "/Users/a b/wells",
        "/x/$(id)/wells",
        "/x/`id`",
        "/x/../wells",
        "/x;rm",
        "/x\nwells",
        "~/.local/bin/wells",
    ] {
        assert!(!is_safe_remote_bin(bad), "{bad:?}");
    }
    let mut config = MachineConfig::new(
        "dev@mac",
        Some("mac"),
        None,
        None,
        PathBuf::from("/tmp/w-x/m-mac.sock"),
    )
    .expect("config");
    assert_eq!(config.remote_wells_program(), "wells");
    config.remote_wells_bin = Some("/x/$(id)".into());
    assert_eq!(config.remote_wells_program(), "wells");
    config.remote_wells_bin = Some("/Users/dev/.local/bin/wells".into());
    assert_eq!(config.remote_wells_program(), "/Users/dev/.local/bin/wells");
}

#[test]
fn exit_codes_and_stderr_map_to_actionable_errors() {
    let cases = [
        (run(Some(70), "Linux x86_64\n"), "unsupported_platform"),
        (run(Some(73), "mkdir: Permission denied"), "permission"),
        (run(Some(77), "mv: rename failed"), "permission"),
        (
            run(Some(74), "cat: stdout: No space left on device"),
            "disk_full",
        ),
        (run(Some(73), "No space left on device"), "disk_full"),
        (run(Some(74), "cat: Input/output error"), "write_failed"),
        (run(Some(75), ""), "transfer_incomplete"),
        (run(Some(76), ""), "checksum_mismatch"),
        (run(Some(78), "error: bind failed"), "daemon_start"),
        (run(Some(64), ""), "malformed"),
        (run(Some(255), "Permission denied (publickey)."), "ssh"),
        (run(Some(255), "Connection refused"), "ssh"),
    ];
    for (outcome, kind) in cases {
        assert_eq!(
            classify_install_failure(&outcome).kind(),
            kind,
            "{:?}",
            outcome.stderr
        );
    }
    let linux = classify_install_failure(&run(Some(70), "Linux x86_64\n"));
    assert!(linux.message().contains("Linux x86_64"), "{linux}");
    let auth = classify_install_failure(&run(Some(255), "Permission denied (publickey)."));
    assert!(matches!(
        auth,
        InstallError::Ssh(SshFailureKind::AuthRequired { .. })
    ));
    let timeout = RemoteRun {
        timed_out: true,
        ..run(None, "")
    };
    assert!(matches!(
        classify_install_failure(&timeout),
        InstallError::Ssh(SshFailureKind::Timeout { .. })
    ));
    let full = classify_install_failure(&run(Some(74), "No space left on device"));
    assert!(full.message().contains("nothing was installed"));
}

#[test]
fn progress_labels_describe_each_step() {
    assert!(
        InstallStep::Uploading {
            bytes: 3 * 1_048_576
        }
        .label()
        .contains("3.0 MB")
    );
    assert!(InstallStep::CheckingPlatform.label().contains("Checking"));
}

#[test]
fn local_binary_must_exist_and_be_absolute() {
    assert!(matches!(
        inspect_local_binary(std::path::Path::new("wells")),
        Err(InstallError::LocalBinary(_))
    ));
    assert!(matches!(
        inspect_local_binary(std::path::Path::new("/nonexistent/wells-f79")),
        Err(InstallError::LocalBinary(_))
    ));
}
