//! Persistent macOS PTY runtime, VT100 engine, OSC 7501 scanner, and Unix socket daemon.
//!
//! Features are tracked in `features/F02-*.md` through `features/F11-*.md`.

pub mod client;
pub mod error;
pub mod handshake;
pub mod keys;
pub mod launchd;
pub mod logrotate;
pub mod notify;
pub mod osc7501;
pub mod paths;
pub mod persist;
pub mod pid;
pub mod server;
pub mod session;
pub mod statefile;
pub mod vt;

pub use client::{
    AttachClient, AttachEvent, AttachReader, AttachWriter, DEFAULT_RPC_TIMEOUT,
    DEFAULT_START_TIMEOUT, DEFAULT_STOP_TIMEOUT, DaemonClient, EventSubscription, StopOutcome,
    ensure_running, ensure_running_with_env, probe_daemon, spawn_detached_daemon,
    spawn_detached_daemon_with_env, stop_daemon,
};
pub use error::CoreError;
pub use handshake::{
    BINARY_VERSION, DAEMON_RESTART_HINT, VersionCheck, VersionInfo, check_daemon_version,
    compare_versions, format_version_warning,
};
pub use keys::{encode_named_key, encode_send_payload};
pub use launchd::{
    BootoutOutcome, DEFAULT_LAUNCHCTL_PATH, ENV_WELLS_LAUNCHCTL, InstallReport,
    LAUNCHD_FALLBACK_PATH, LAUNCHD_LABEL, LAUNCHD_PROGRAM_ARGS, Launchctl, LaunchdEnv,
    UninstallReport, bootout_args, bootstrap_args, default_plist_path, gui_domain,
    install_launch_agent, render_plist, service_target, uninstall_launch_agent, xml_escape,
};
pub use logrotate::{
    DEFAULT_LOG_ROTATE_INTERVAL, DEFAULT_LOG_ROTATE_KEEP, DEFAULT_LOG_ROTATE_THRESHOLD_BYTES,
    LogRotationPolicy, RotationOutcome, rotate_if_needed, rotated_log_path,
    spawn_log_rotation_task,
};
pub use notify::{
    DEFAULT_NOTIFICATION_COOLDOWN, ENV_WELLS_DISABLE_NOTIFICATIONS, ENV_WELLS_NOTIFY_COOLDOWN_MS,
    ENV_WELLS_NOTIFY_ON_DONE, MacOsNotifier, MockNotifier, NotificationConfig,
    NotificationDispatcher, NotificationFilter, NotificationPayload, Notifier,
    escape_applescript_string, format_osascript_command, spawn_notification_listener,
};
pub use osc7501::{
    MAX_OSC7501_PAYLOAD_LEN, OSC7501_PROBE_ACK, Osc7501Event, Osc7501Scanner, Osc7501Update,
    parse_osc7501_payload,
};
pub use paths::{
    ENV_WELLS_LOG_DIR, ENV_WELLS_SOCKET, ENV_WELLS_STATE_DIR, MACOS_SUN_PATH_LIMIT, RuntimePaths,
    current_uid, default_socket_path_for_uid, pid_path_for_socket, validate_socket_path,
};
pub use persist::{
    AuditEntry, AuditKind, LOST_ON_RESTART_REASON, MAX_RECORD_EVENTS, RecordScan,
    SESSION_RECORD_SCHEMA_VERSION, SESSIONS_DIR_NAME, SessionRecord, SessionStore, record_path,
    resolve_record, scan_records, sessions_dir,
};
pub use pid::{
    PidStatus, classify_pid_content, inspect_pid_file, is_process_alive, read_pid_file,
    remove_pid_file, remove_pid_file_if_matches, write_pid_file,
};
pub use server::{DaemonServer, DaemonState, DispatchOutcome, ShutdownHandle};
pub use session::{
    ATTACH_OUTPUT_CAPACITY, AttachSession, DEFAULT_KILL_GRACE_MS, DEFAULT_WAIT_CONDITIONS,
    EVENT_BUS_CAPACITY, SessionManager, event_matches_filter, is_process_group_alive,
    match_wait_conditions, resolve_target_in,
};
pub use statefile::{is_temp_state_file, read_json, write_json_atomic};
pub use vt::{DEFAULT_SCROLLBACK_LINES, RAW_RING_BUFFER_CAPACITY, RawRingBuffer, TerminalScreen};
pub use wells_protocol::PROTOCOL_VERSION;
