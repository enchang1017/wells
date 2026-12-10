use std::fs;
use std::time::Duration;

use wells_core::{
    DEFAULT_LOG_ROTATE_THRESHOLD_BYTES, DaemonServer, RuntimePaths, pid_path_for_socket,
    rotated_log_path,
};
use wells_test_harness::{TestSandbox, wait_until};

const OVERSIZE_EXTRA_BYTES: u64 = 1;

#[tokio::test]
async fn daemon_rotates_oversized_log_at_startup() {
    let mut sandbox = TestSandbox::new().expect("create TestSandbox");
    let paths = RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    };
    let log_path = paths.daemon_log_path();
    let oversized = DEFAULT_LOG_ROTATE_THRESHOLD_BYTES + OVERSIZE_EXTRA_BYTES;
    fs::File::create(&log_path)
        .and_then(|file| file.set_len(oversized))
        .expect("create oversized daemon.log");

    let server = DaemonServer::bind(paths.clone()).await.expect("bind");
    let shutdown = server.shutdown_handle();
    let server_task = tokio::spawn(server.run());

    let first_generation = rotated_log_path(&log_path, 1);
    wait_until(
        Duration::from_secs(2),
        Duration::from_millis(20),
        "daemon.log rotated to daemon.log.1 and truncated",
        || {
            let rotated = fs::metadata(&first_generation).map(|m| m.len()).ok();
            let current = fs::metadata(&log_path).map(|m| m.len()).ok();
            async move { (rotated == Some(oversized) && current == Some(0)).then_some(()) }
        },
    )
    .await
    .expect("startup rotation");

    shutdown.trigger();
    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server exits")
        .expect("join")
        .expect("clean exit");
    sandbox.assert_no_leaks().expect("zero process leaks");
}
