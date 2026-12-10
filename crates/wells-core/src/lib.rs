//! Persistent macOS PTY runtime, VT100 engine, OSC 7501 scanner, and Unix socket daemon.
//!
//! Features are tracked in `features/F02-*.md` through `features/F11-*.md`.

pub mod client;
pub mod error;
pub mod keys;
pub mod launchd;
pub mod logrotate;
pub mod machine;
pub mod notify;
pub mod osc7501;
pub mod paths;
pub mod pid;
pub mod server;
pub mod session;
pub mod vt;

pub use client::{
    AttachClient, AttachEvent, AttachReader, AttachWriter, DEFAULT_RPC_TIMEOUT,
    DEFAULT_START_TIMEOUT, DEFAULT_STOP_TIMEOUT, DaemonClient, EventSubscription, StopOutcome,
    ensure_running, probe_daemon, spawn_detached_daemon, stop_daemon,
};
pub use error::CoreError;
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
pub use machine::{
    DEFAULT_BACKOFF_INITIAL, DEFAULT_BACKOFF_MAX, DEFAULT_BACKOFF_MULTIPLIER,
    DEFAULT_HEALTH_POLL_INTERVAL, DEFAULT_REMOTE_SOCKET, DEFAULT_SSH_BIN, FederatedSession,
    FederatedSessionList, LOCAL_MACHINE_ALIAS, MACHINES_FILE_NAME, MachineConfig, MachineError,
    MachineHealth, MachineQueryWarning, MachineRegistry, MachineStatus, MachineTarget,
    MachineTunnelHandle, ReconnectBackoff, ResolvedMachineTarget, SshForwardSpec,
    default_local_socket_for_alias, derive_default_alias, list_federated_sessions,
    machines_registry_path, probe_machine_status, resolve_socket_for_target,
    validate_machine_alias, validate_ssh_host,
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
pub use vt::{DEFAULT_SCROLLBACK_LINES, RAW_RING_BUFFER_CAPACITY, RawRingBuffer, TerminalScreen};
pub use wells_protocol::PROTOCOL_VERSION;
