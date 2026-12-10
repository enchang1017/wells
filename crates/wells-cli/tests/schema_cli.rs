use std::collections::BTreeSet;
use std::process::Command;

use serde_json::Value;
use wells_protocol::{ALL_METHODS, OPENRPC_VERSION, PROTOCOL_VERSION};

#[test]
fn wells_schema_prints_valid_openrpc_document_with_all_methods() {
    let output = Command::new(env!("CARGO_BIN_EXE_wells"))
        .arg("schema")
        .output()
        .expect("failed to execute `wells schema`");

    assert!(
        output.status.success(),
        "expected exit code 0, got {:?}; stderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("schema output must be valid UTF-8");
    let doc: Value = serde_json::from_str(&stdout).expect("stdout must be valid JSON");

    assert_eq!(doc["openrpc"].as_str(), Some(OPENRPC_VERSION));
    assert_eq!(doc["info"]["version"].as_str(), Some(PROTOCOL_VERSION));

    let methods = doc["methods"]
        .as_array()
        .expect("schema must contain a `methods` array");
    assert_eq!(methods.len(), ALL_METHODS.len());

    let found: BTreeSet<&str> = methods
        .iter()
        .map(|m| m["name"].as_str().expect("method must have string name"))
        .collect();
    let expected: BTreeSet<&str> = ALL_METHODS.into_iter().collect();
    assert_eq!(found, expected);
}

#[test]
fn wells_schema_compact_outputs_single_line_json() {
    let output = Command::new(env!("CARGO_BIN_EXE_wells"))
        .args(["schema", "--compact"])
        .output()
        .expect("failed to execute `wells schema --compact`");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("valid UTF-8");
    let trimmed = stdout.trim_end_matches('\n');
    assert!(
        !trimmed.contains('\n'),
        "compact schema must be single-line"
    );

    let doc: Value = serde_json::from_str(trimmed).expect("compact stdout must be valid JSON");
    assert_eq!(doc["openrpc"].as_str(), Some(OPENRPC_VERSION));
}

#[test]
fn wells_protocol_version_flag_still_works() {
    let output = Command::new(env!("CARGO_BIN_EXE_wells"))
        .arg("--protocol-version")
        .output()
        .expect("failed to execute `wells --protocol-version`");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("valid UTF-8");
    assert_eq!(stdout.trim(), PROTOCOL_VERSION);
}
