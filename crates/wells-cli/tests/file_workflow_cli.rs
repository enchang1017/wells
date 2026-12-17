use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use wells_core::{
    ATTACHMENTS_DIR_NAME, FILE_EXIT_CODE_AMBIGUOUS_MATCH, FILE_EXIT_CODE_AMBIGUOUS_PATH,
    FILE_EXIT_CODE_ATTACHMENT_TOO_LARGE, FILE_EXIT_CODE_SOURCE_CHANGED,
    FILE_EXIT_CODE_TARGET_EXISTS, decode_base64, is_wells_temp_file, sha256_hex,
};
use wells_test_harness::{TestSandbox, wait_until};

fn wells_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wells"))
}

fn write_executable(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, content).expect("write helper script");
    let mut perms = fs::metadata(&path).expect("stat helper").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod +x helper");
    path
}

fn count_temp_files(dir: &Path) -> usize {
    if !dir.exists() {
        return 0;
    }
    fs::read_dir(dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .filter(|entry| is_wells_temp_file(&entry.path()))
        .count()
}

fn register_stdio_machine(sandbox: &TestSandbox, alias: &str) {
    let out = sandbox
        .command(wells_bin())
        .args([
            "machine",
            "add",
            "dev@box.internal",
            "--name",
            alias,
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--json",
        ])
        .output()
        .expect("register stdio test machine");
    assert!(
        out.status.success(),
        "wells machine add failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn file_workflow_read_preview_write_and_exact_replace_over_machine_transport() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    register_stdio_machine(&sandbox, "box");

    let remote_dir = sandbox.root_dir().join("remote-work");
    let target = remote_dir.join("nested").join("config.toml");
    let target_str = target.to_str().unwrap();

    // 1. Atomic create with `--create-only` + `--create-parents` over registered `--machine box`.
    let initial_body = "mode = \"dev\"\nport = 8080\nlabel = \"alpha\"\n";
    let create_out = sandbox
        .command(wells_bin())
        .args([
            "file",
            "write",
            target_str,
            "--machine",
            "box",
            "--content",
            initial_body,
            "--create-only",
            "--create-parents",
            "--json",
        ])
        .output()
        .expect("run wells file write --create-only");
    assert!(
        create_out.status.success(),
        "write failed: stdout={} stderr={}",
        String::from_utf8_lossy(&create_out.stdout),
        String::from_utf8_lossy(&create_out.stderr)
    );
    let create_json: Value = serde_json::from_slice(&create_out.stdout).expect("write JSON");
    assert_eq!(create_json["ok"], true);
    assert_eq!(create_json["mode"], "machine");
    assert_eq!(create_json["machine"], "box");
    assert_eq!(create_json["created"], true);
    let sha1 = create_json["sha256"].as_str().expect("sha256").to_owned();
    assert_eq!(sha1, sha256_hex(initial_body.as_bytes()));
    assert_eq!(count_temp_files(target.parent().unwrap()), 0);

    // Second `--create-only` must abort cleanly with TargetAlreadyExists and preserve content.
    let dup_create = sandbox
        .command(wells_bin())
        .args([
            "file",
            "write",
            target_str,
            "--machine",
            "box",
            "--content",
            "overwrite",
            "--create-only",
            "--json",
        ])
        .output()
        .expect("run duplicate create-only");
    assert_eq!(
        dup_create.status.code(),
        Some(i32::from(FILE_EXIT_CODE_TARGET_EXISTS))
    );
    let dup_json: Value = serde_json::from_slice(&dup_create.stdout).expect("dup JSON");
    assert_eq!(dup_json["error_kind"], "target_already_exists");
    assert_eq!(fs::read_to_string(&target).unwrap(), initial_body);

    // 2. Read via `--json` (full + sliced) and raw stdout.
    let read_out = sandbox
        .command(wells_bin())
        .args(["file", "read", target_str, "--machine", "box", "--json"])
        .output()
        .expect("run wells file read --json");
    assert!(read_out.status.success());
    let read_json: Value = serde_json::from_slice(&read_out.stdout).expect("read JSON");
    assert_eq!(read_json["ok"], true);
    assert_eq!(read_json["sha256"], sha1);
    assert_eq!(read_json["size"], initial_body.len() as u64);
    assert_eq!(read_json["is_utf8"], true);
    assert_eq!(read_json["content"], initial_body);
    assert_eq!(read_json["truncated"], false);

    let slice_out = sandbox
        .command(wells_bin())
        .args([
            "file",
            "read",
            target_str,
            "--machine",
            "box",
            "--offset",
            "13",
            "--limit",
            "11",
            "--json",
        ])
        .output()
        .expect("run sliced read");
    assert!(slice_out.status.success());
    let slice_json: Value = serde_json::from_slice(&slice_out.stdout).expect("slice JSON");
    assert_eq!(slice_json["content"], "port = 8080");
    assert_eq!(slice_json["sha256"], sha1);
    assert_eq!(slice_json["truncated"], true);

    let raw_out = sandbox
        .command(wells_bin())
        .args(["file", "read", target_str, "--machine", "box"])
        .output()
        .expect("run raw read");
    assert!(raw_out.status.success());
    assert_eq!(raw_out.stdout, initial_body.as_bytes());

    // 3. Overwrite preview (`--preview`) returns unified diff WITHOUT mutating target.
    let preview_write = sandbox
        .command(wells_bin())
        .args([
            "file",
            "write",
            target_str,
            "--machine",
            "box",
            "--content",
            "mode = \"prod\"\nport = 8080\nlabel = \"alpha\"\n",
            "--preview",
            "--json",
        ])
        .output()
        .expect("run write preview");
    assert!(preview_write.status.success());
    let pw_json: Value = serde_json::from_slice(&preview_write.stdout).expect("preview JSON");
    assert_eq!(pw_json["ok"], true);
    assert_eq!(pw_json["preview"], true);
    assert_eq!(pw_json["target_exists"], true);
    assert_eq!(pw_json["current_sha256"], sha1);
    assert_eq!(pw_json["unchanged"], false);
    let pw_diff = pw_json["diff"].as_str().expect("write diff");
    assert!(pw_diff.contains("-mode = \"dev\""), "diff={pw_diff}");
    assert!(pw_diff.contains("+mode = \"prod\""), "diff={pw_diff}");
    assert_eq!(fs::read_to_string(&target).unwrap(), initial_body);
    assert_eq!(count_temp_files(target.parent().unwrap()), 0);

    // 4. Exact replace preview -> commit with `--expected-sha256`.
    let preview_rep = sandbox
        .command(wells_bin())
        .args([
            "file",
            "replace",
            target_str,
            "--machine",
            "box",
            "--old",
            "port = 8080",
            "--new",
            "port = 9090",
            "--preview",
            "--json",
        ])
        .output()
        .expect("run replace preview");
    assert!(preview_rep.status.success());
    let pr_json: Value = serde_json::from_slice(&preview_rep.stdout).expect("replace preview JSON");
    assert_eq!(pr_json["preview"], true);
    assert_eq!(pr_json["replacements"], 1);
    assert!(
        pr_json["diff"]
            .as_str()
            .unwrap_or("")
            .contains("+port = 9090")
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), initial_body);

    let rep_out = sandbox
        .command(wells_bin())
        .args([
            "file",
            "replace",
            target_str,
            "--machine",
            "box",
            "--old",
            "port = 8080",
            "--new",
            "port = 9090",
            "--expected-sha256",
            &sha1,
            "--json",
        ])
        .output()
        .expect("run replace commit");
    assert!(
        rep_out.status.success(),
        "replace failed: stdout={} stderr={}",
        String::from_utf8_lossy(&rep_out.stdout),
        String::from_utf8_lossy(&rep_out.stderr)
    );
    let rep_json: Value = serde_json::from_slice(&rep_out.stdout).expect("replace JSON");
    assert_eq!(rep_json["ok"], true);
    assert_eq!(rep_json["replacements"], 1);
    assert_eq!(rep_json["previous_sha256"], sha1);
    let expected_after = "mode = \"dev\"\nport = 9090\nlabel = \"alpha\"\n";
    assert_eq!(
        rep_json["sha256"].as_str(),
        Some(sha256_hex(expected_after.as_bytes()).as_str())
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), expected_after);
    assert_eq!(count_temp_files(target.parent().unwrap()), 0);

    // 5. Stdin write via relative path + explicit `--cwd` + ambiguous replace vs `--all`.
    let mut stdin_child = sandbox
        .command(wells_bin())
        .args([
            "file",
            "write",
            "nested/dup.txt",
            "--machine",
            "box",
            "--cwd",
            remote_dir.to_str().unwrap(),
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stdin write");
    stdin_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"item\nother\nitem\n")
        .expect("write stdin");
    let stdin_out = stdin_child.wait_with_output().expect("wait stdin write");
    assert!(stdin_out.status.success());

    let dup_file = remote_dir.join("nested").join("dup.txt");
    let ambig = sandbox
        .command(wells_bin())
        .args([
            "file",
            "replace",
            "nested/dup.txt",
            "--machine",
            "box",
            "--cwd",
            remote_dir.to_str().unwrap(),
            "--old",
            "item",
            "--new",
            "updated",
            "--json",
        ])
        .output()
        .expect("run ambiguous replace");
    assert_eq!(
        ambig.status.code(),
        Some(i32::from(FILE_EXIT_CODE_AMBIGUOUS_MATCH))
    );
    let ambig_json: Value = serde_json::from_slice(&ambig.stdout).expect("ambig JSON");
    assert_eq!(ambig_json["error_kind"], "ambiguous_match");
    assert_eq!(ambig_json["match_count"], 2);
    assert_eq!(
        fs::read_to_string(&dup_file).unwrap(),
        "item\nother\nitem\n"
    );

    let rep_all = sandbox
        .command(wells_bin())
        .args([
            "file",
            "replace",
            "nested/dup.txt",
            "--machine",
            "box",
            "--cwd",
            remote_dir.to_str().unwrap(),
            "--old",
            "item",
            "--new",
            "updated",
            "--all",
            "--json",
        ])
        .output()
        .expect("run replace --all");
    assert!(rep_all.status.success());
    let rep_all_json: Value = serde_json::from_slice(&rep_all.stdout).expect("replace all JSON");
    assert_eq!(rep_all_json["replacements"], 2);
    assert_eq!(
        fs::read_to_string(&dup_file).unwrap(),
        "updated\nother\nupdated\n"
    );
    assert_eq!(count_temp_files(dup_file.parent().unwrap()), 0);
}

#[test]
fn file_workflow_source_changed_and_overwrite_guards_abort_cleanly() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    register_stdio_machine(&sandbox, "box");

    let target = sandbox.root_dir().join("concurrent.txt");
    let target_str = target.to_str().unwrap();
    fs::write(&target, "version-1\n").expect("seed file");

    // Read initial snapshot over remote transport.
    let read_out = sandbox
        .command(wells_bin())
        .args(["file", "read", target_str, "--machine", "box", "--json"])
        .output()
        .expect("read snapshot");
    assert!(read_out.status.success());
    let read_json: Value = serde_json::from_slice(&read_out.stdout).expect("read JSON");
    let sha1 = read_json["sha256"].as_str().expect("sha1").to_owned();

    // Out-of-band concurrent edit happens before our write / replace / send.
    let external_edit = "version-2-out-of-band\n";
    fs::write(&target, external_edit).expect("simulate external edit");
    let sha2 = sha256_hex(external_edit.as_bytes());
    assert_ne!(sha1, sha2);

    // 1. `wells file write --expected-sha256 <stale>` aborts with SourceChanged.
    let write_stale = sandbox
        .command(wells_bin())
        .args([
            "file",
            "write",
            target_str,
            "--machine",
            "box",
            "--content",
            "clobber-attempt\n",
            "--expected-sha256",
            &sha1,
            "--json",
        ])
        .output()
        .expect("write with stale sha");
    assert_eq!(
        write_stale.status.code(),
        Some(i32::from(FILE_EXIT_CODE_SOURCE_CHANGED))
    );
    let ws_json: Value = serde_json::from_slice(&write_stale.stdout).expect("stale write JSON");
    assert_eq!(ws_json["ok"], false);
    assert_eq!(ws_json["error_kind"], "source_changed");
    assert_eq!(ws_json["expected_sha256"], sha1);
    assert_eq!(ws_json["actual_sha256"], sha2);
    assert_eq!(fs::read_to_string(&target).unwrap(), external_edit);
    assert_eq!(count_temp_files(sandbox.root_dir()), 0);

    // 2. `wells file replace --expected-sha256 <stale>` aborts with SourceChanged.
    let replace_stale = sandbox
        .command(wells_bin())
        .args([
            "file",
            "replace",
            target_str,
            "--machine",
            "box",
            "--old",
            "out-of-band",
            "--new",
            "clobbered",
            "--expected-sha256",
            &sha1,
            "--json",
        ])
        .output()
        .expect("replace with stale sha");
    assert_eq!(
        replace_stale.status.code(),
        Some(i32::from(FILE_EXIT_CODE_SOURCE_CHANGED))
    );
    let rs_json: Value = serde_json::from_slice(&replace_stale.stdout).expect("stale replace JSON");
    assert_eq!(rs_json["error_kind"], "source_changed");
    assert_eq!(fs::read_to_string(&target).unwrap(), external_edit);
    assert_eq!(count_temp_files(sandbox.root_dir()), 0);

    // 3. `wells file send` overwrite guards:
    let local_src = sandbox.root_dir().join("local_update.txt");
    fs::write(&local_src, "version-3-from-send\n").expect("write local_src");

    // 3a. Stale `--expected-sha256` -> SourceChanged.
    let send_stale = sandbox
        .command(wells_bin())
        .args([
            "file",
            "send",
            local_src.to_str().unwrap(),
            target_str,
            "--machine",
            "box",
            "--expected-sha256",
            &sha1,
            "--json",
        ])
        .output()
        .expect("send with stale sha");
    assert_eq!(
        send_stale.status.code(),
        Some(i32::from(FILE_EXIT_CODE_SOURCE_CHANGED))
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), external_edit);

    // 3b. Missing both `--expected-sha256` and `--force` on existing file -> TargetAlreadyExists.
    let send_unguarded = sandbox
        .command(wells_bin())
        .args([
            "file",
            "send",
            local_src.to_str().unwrap(),
            target_str,
            "--machine",
            "box",
            "--json",
        ])
        .output()
        .expect("send without guard");
    assert_eq!(
        send_unguarded.status.code(),
        Some(i32::from(FILE_EXIT_CODE_TARGET_EXISTS))
    );
    let su_json: Value = serde_json::from_slice(&send_unguarded.stdout).expect("unguarded JSON");
    assert_eq!(su_json["error_kind"], "target_already_exists");
    assert_eq!(fs::read_to_string(&target).unwrap(), external_edit);

    // 3c. Fresh `--expected-sha256 <sha2>` succeeds atomically!
    let send_ok = sandbox
        .command(wells_bin())
        .args([
            "file",
            "send",
            local_src.to_str().unwrap(),
            target_str,
            "--machine",
            "box",
            "--expected-sha256",
            &sha2,
            "--json",
        ])
        .output()
        .expect("send with current sha");
    assert!(send_ok.status.success());
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "version-3-from-send\n"
    );
    assert_eq!(count_temp_files(sandbox.root_dir()), 0);
}

#[test]
fn file_workflow_ambiguous_path_directory_failure_and_interrupted_transfer_leave_zero_half_files() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let work_dir = sandbox.root_dir().join("safe-dir");
    fs::create_dir_all(&work_dir).expect("create safe-dir");

    // 1. Ambiguous / traversal / tilde / trailing-slash paths rejected before touching disk.
    for bad in [
        "relative.txt",
        "../escape.txt",
        "/tmp/a/../b.txt",
        "~/secret.txt",
        "/tmp/trailing-dir/",
    ] {
        let out = sandbox
            .command(wells_bin())
            .args([
                "file",
                "write",
                bad,
                "--transport-cmd",
                wells_bin().to_str().unwrap(),
                "--transport-cmd",
                "transport",
                "--transport-cmd",
                "stdio",
                "--content",
                "nope",
                "--json",
            ])
            .output()
            .expect("run write with bad path");
        assert_eq!(
            out.status.code(),
            Some(i32::from(FILE_EXIT_CODE_AMBIGUOUS_PATH)),
            "expected AmbiguousPath for {bad:?}, stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).expect("bad path JSON");
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error_kind"], "ambiguous_path");
    }

    // 2. Writing onto an existing directory fails cleanly with 0 temp files.
    let occupied_dir = work_dir.join("occupied");
    fs::create_dir_all(occupied_dir.join("inner")).expect("create occupied dir");
    let dir_out = sandbox
        .command(wells_bin())
        .args([
            "file",
            "write",
            occupied_dir.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--content",
            "should-fail",
            "--json",
        ])
        .output()
        .expect("write onto directory");
    assert!(!dir_out.status.success());
    let dir_json: Value = serde_json::from_slice(&dir_out.stdout).expect("dir err JSON");
    assert_eq!(dir_json["error_kind"], "is_directory");
    assert!(occupied_dir.join("inner").is_dir());
    assert_eq!(count_temp_files(&work_dir), 0);

    // 3. Real cross-process interrupted upload: proxy forwards Hello, FileOpStart, and the first
    //    64 KiB StdinChunk to real `wells transport stdio`, then abruptly drops the pipe WITHOUT
    //    forwarding StdinEof. Remote `wells transport stdio` MUST discard `.wells-tmp-*` and leave
    //    existing targets completely untouched (and brand-new targets nonexistent).
    let drop_proxy = write_executable(
        sandbox.root_dir(),
        "drop_mid_upload.py",
        r#"#!/usr/bin/env python3
import os, struct, subprocess, sys, threading

MAGIC = b"WT01"
TAG_STDIN_CHUNK = 0x05

def read_exact(stream, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = stream.read(n - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)

def read_frame(stream):
    hdr = read_exact(stream, 13)
    if hdr is None:
        return None
    assert hdr[:4] == MAGIC, f"bad magic: {hdr[:4]!r}"
    tag = hdr[4]
    length = struct.unpack(">Q", hdr[5:13])[0]
    payload = read_exact(stream, length) if length else b""
    if payload is None:
        return None
    return tag, hdr + payload

wells_exe = sys.argv[1]
proc = subprocess.Popen(
    [wells_exe, "transport", "stdio"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
)

# Forward server -> client frames in background until server closes.
def pump_server_to_client():
    while True:
        data = proc.stdout.read(4096)
        if not data:
            break
        try:
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
        except BrokenPipeError:
            break

t = threading.Thread(target=pump_server_to_client, daemon=True)
t.start()

chunks_forwarded = 0
while True:
    frame = read_frame(sys.stdin.buffer)
    if frame is None:
        break
    tag, raw = frame
    proc.stdin.write(raw)
    proc.stdin.flush()
    if tag == TAG_STDIN_CHUNK:
        chunks_forwarded += 1
        if chunks_forwarded == 1:
            # Deliberately drop remote stdin mid-upload WITHOUT StdinEof!
            proc.stdin.close()
            proc.wait(timeout=5)
            sys.exit(1)

proc.stdin.close()
proc.wait(timeout=5)
sys.exit(1)
"#,
    );

    let big_src = sandbox.root_dir().join("big_upload.bin");
    let big_payload = vec![0x5Au8; 256 * 1024];
    fs::write(&big_src, &big_payload).expect("write 256 KiB src");

    // 3a. Overwriting an existing file -> original intact + 0 `.wells-tmp-*`.
    let existing = work_dir.join("precious.bin");
    let original_bytes = b"precious-original-bytes-must-survive";
    fs::write(&existing, original_bytes).expect("seed precious file");

    let drop_existing = sandbox
        .command(wells_bin())
        .args([
            "file",
            "send",
            big_src.to_str().unwrap(),
            existing.to_str().unwrap(),
            "--transport-cmd",
            "python3",
            "--transport-cmd",
            drop_proxy.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--force",
            "--json",
        ])
        .output()
        .expect("run interrupted overwrite send");
    assert!(
        !drop_existing.status.success(),
        "interrupted transfer must fail"
    );
    assert_eq!(fs::read(&existing).unwrap(), original_bytes);
    assert_eq!(count_temp_files(&work_dir), 0);

    // 3b. Creating a brand-new file -> target does NOT exist + 0 `.wells-tmp-*`.
    let brand_new = work_dir.join("never_committed.bin");
    let drop_new = sandbox
        .command(wells_bin())
        .args([
            "file",
            "send",
            big_src.to_str().unwrap(),
            brand_new.to_str().unwrap(),
            "--transport-cmd",
            "python3",
            "--transport-cmd",
            drop_proxy.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run interrupted new-file send");
    assert!(
        !drop_new.status.success(),
        "interrupted new-file transfer must fail"
    );
    assert!(
        !brand_new.exists(),
        "aborted transfer must never create half-written target file"
    );
    assert_eq!(count_temp_files(&work_dir), 0);
}

#[tokio::test]
async fn file_workflow_binary_send_and_remote_stage_attachment_with_paste_and_size_cap() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");

    // 1. Binary `wells file send` (256 KiB containing NUL, 0xFF, non-UTF8, CRLF, LF) + read verify.
    let payload_len = 256 * 1024;
    let mut bin_payload = Vec::with_capacity(payload_len);
    let mut state: u32 = 0xCAFE_BABE;
    for i in 0..payload_len {
        if i % 97 == 0 {
            bin_payload.push(0x00);
        } else if i % 97 == 1 {
            bin_payload.push(0xFF);
        } else if i % 97 == 2 {
            bin_payload.push(b'\r');
        } else if i % 97 == 3 {
            bin_payload.push(b'\n');
        } else {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            bin_payload.push((state >> 24) as u8);
        }
    }
    let expected_bin_sha = sha256_hex(&bin_payload);

    let local_bin = sandbox.root_dir().join("local.bin");
    let remote_bin = sandbox.root_dir().join("remote.bin");
    fs::write(&local_bin, &bin_payload).expect("write local binary");

    let send_bin = sandbox
        .command(wells_bin())
        .args([
            "file",
            "send",
            local_bin.to_str().unwrap(),
            remote_bin.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--json",
        ])
        .output()
        .expect("send binary file");
    assert!(
        send_bin.status.success(),
        "binary send failed: stdout={} stderr={}",
        String::from_utf8_lossy(&send_bin.stdout),
        String::from_utf8_lossy(&send_bin.stderr)
    );
    let send_json: Value = serde_json::from_slice(&send_bin.stdout).expect("send JSON");
    assert_eq!(send_json["sha256"], expected_bin_sha);
    assert_eq!(send_json["size"], payload_len as u64);
    assert_eq!(fs::read(&remote_bin).unwrap(), bin_payload);

    let read_bin = sandbox
        .command(wells_bin())
        .args([
            "file",
            "read",
            remote_bin.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--limit",
            "128",
            "--json",
        ])
        .output()
        .expect("read binary slice");
    assert!(read_bin.status.success());
    let rb_json: Value = serde_json::from_slice(&read_bin.stdout).expect("read bin JSON");
    assert_eq!(rb_json["is_utf8"], false);
    assert_eq!(rb_json["sha256"], expected_bin_sha);
    let decoded_slice =
        decode_base64(rb_json["content_base64"].as_str().expect("base64")).expect("valid base64");
    assert_eq!(decoded_slice, &bin_payload[..128]);

    // 2. Remote attachment staging (`0700` dir, `0600` file, sanitized filename, exact SHA-256).
    let png_bytes: Vec<u8> = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-mock-png-attachment".to_vec();
    let png_sha = sha256_hex(&png_bytes);
    let local_png = sandbox.root_dir().join("My Screenshot (1).png");
    fs::write(&local_png, &png_bytes).expect("write local PNG");

    let stage_out = sandbox
        .command(wells_bin())
        .args([
            "file",
            "stage-attachment",
            local_png.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--json",
        ])
        .output()
        .expect("stage attachment");
    assert!(
        stage_out.status.success(),
        "stage-attachment failed: stdout={} stderr={}",
        String::from_utf8_lossy(&stage_out.stdout),
        String::from_utf8_lossy(&stage_out.stderr)
    );
    let stage_json: Value = serde_json::from_slice(&stage_out.stdout).expect("stage JSON");
    assert_eq!(stage_json["ok"], true);
    assert_eq!(stage_json["sha256"], png_sha);
    assert_eq!(stage_json["size"], png_bytes.len() as u64);
    assert_eq!(stage_json["pasted"], false);

    let staged_path = PathBuf::from(stage_json["path"].as_str().expect("staged path"));
    let staging_dir = sandbox.state_dir().join(ATTACHMENTS_DIR_NAME);
    assert_eq!(staged_path.parent(), Some(staging_dir.as_path()));
    assert!(staged_path.to_string_lossy().ends_with(".png"));
    assert_eq!(fs::read(&staged_path).unwrap(), png_bytes);

    let dir_mode = fs::metadata(&staging_dir)
        .expect("stat staging dir")
        .permissions()
        .mode()
        & 0o777;
    let file_mode = fs::metadata(&staged_path)
        .expect("stat staged file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "staging dir must be private 0700");
    assert_eq!(file_mode, 0o600, "staged attachment must be private 0600");
    assert_eq!(count_temp_files(&staging_dir), 0);

    // 3. Oversized attachment rejection leaves ZERO extra remote files and ZERO `.wells-tmp-*`.
    let count_before = fs::read_dir(&staging_dir).unwrap().count();
    let oversized_local = sandbox.root_dir().join("oversized.bin");
    fs::write(&oversized_local, vec![0xEFu8; 512]).expect("write oversized local file");

    let oversize_out = sandbox
        .command(wells_bin())
        .args([
            "file",
            "stage-attachment",
            oversized_local.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--max-bytes",
            "64",
            "--json",
        ])
        .output()
        .expect("stage oversized attachment");
    assert_eq!(
        oversize_out.status.code(),
        Some(i32::from(FILE_EXIT_CODE_ATTACHMENT_TOO_LARGE))
    );
    let over_json: Value = serde_json::from_slice(&oversize_out.stdout).expect("oversize JSON");
    assert_eq!(over_json["ok"], false);
    assert_eq!(over_json["error_kind"], "attachment_too_large");
    assert_eq!(over_json["max_bytes"], 64);
    assert_eq!(fs::read_dir(&staging_dir).unwrap().count(), count_before);
    assert_eq!(count_temp_files(&staging_dir), 0);

    // 4. `stage-attachment --paste --session <target>` delivers shell-escaped path into PTY.
    let spawn_out = sandbox
        .command(wells_bin())
        .args(["run", "--bg", "--name", "paste-target", "--", "cat"])
        .output()
        .expect("spawn paste-target session");
    assert!(
        spawn_out.status.success(),
        "wells run failed: stderr={}",
        String::from_utf8_lossy(&spawn_out.stderr)
    );

    let paste_out = sandbox
        .command(wells_bin())
        .args([
            "file",
            "stage-attachment",
            local_png.to_str().unwrap(),
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--session",
            "paste-target",
            "--paste",
            "--json",
        ])
        .output()
        .expect("stage-attachment --paste");
    assert!(
        paste_out.status.success(),
        "stage-attachment --paste failed: stdout={} stderr={}",
        String::from_utf8_lossy(&paste_out.stdout),
        String::from_utf8_lossy(&paste_out.stderr)
    );
    let paste_json: Value = serde_json::from_slice(&paste_out.stdout).expect("paste JSON");
    assert_eq!(paste_json["ok"], true);
    assert_eq!(paste_json["pasted"], true);
    assert_eq!(paste_json["session"], "paste-target");
    let pasted_escaped = paste_json["shell_escaped_path"]
        .as_str()
        .expect("shell_escaped_path")
        .to_owned();

    // Verify the pasted path actually landed in the target PTY session's screen buffer.
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(50),
        "pasted attachment path echoed in session",
        || {
            let escaped = pasted_escaped.clone();
            let out = sandbox
                .command(wells_bin())
                .args(["read", "paste-target"])
                .output();
            async move {
                let out = out.ok()?;
                if !out.status.success() {
                    return None;
                }
                let text = String::from_utf8_lossy(&out.stdout);
                if text.contains(&escaped) {
                    Some(())
                } else {
                    None
                }
            }
        },
    )
    .await
    .expect("pasted path should appear in paste-target PTY");

    // Cleanly stop sandbox daemon so zero orphan processes remain.
    let stop_out = sandbox
        .command(wells_bin())
        .args(["server", "stop", "--force"])
        .output()
        .expect("stop sandbox daemon");
    assert!(stop_out.status.success());
}
