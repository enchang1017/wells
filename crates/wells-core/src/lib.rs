//! Persistent macOS PTY runtime, VT100 engine, OSC 7501 scanner, and Unix socket daemon.
//!
//! Features are tracked in `features/F02-*.md` through `features/F11-*.md`.

pub mod activity;
pub mod adapters;
pub mod client;
pub mod codex_rollout;
pub mod collab;
pub mod delivery;
pub mod desktop_control;
pub mod dir_listing;
pub mod discover;
pub mod distribution;
pub mod error;
pub mod extensions;
pub mod files;
pub mod first_message;
pub mod handshake;
pub mod issues;
pub mod jira;
pub mod keys;
pub mod launchd;
pub mod layout_store;
pub mod logrotate;
pub mod machine;
pub mod machine_mgmt;
pub mod message;
pub mod message_config;
pub mod message_store;
pub mod migrate;
pub mod notify;
pub mod osc7501;
pub mod osc_recovery;
pub mod paths;
pub mod persist;
pub mod pid;
pub mod proc_open_files;
pub mod provider_history;
pub mod quota;
pub mod recovery;
mod recovery_lineage;
pub mod remote_install;
pub mod resume_recovery;
pub mod server;
pub mod session;
pub mod session_title;
pub mod skills;
pub mod statefile;
pub mod stuck;
pub mod submit;
pub mod supervision;
pub mod team;
pub mod team_revive;
pub mod templates;
pub mod transport;
pub mod update;
pub mod vt;

pub use adapters::{
    AGENTS_CONFIG_FILE_NAME, AgentAdapter, AgentAdapterOverride, AgentRegistry,
    ENV_WELLS_AGENTS_CONFIG, default_agents_config_path, detect_from_command,
    extract_session_hash_from_line, is_valid_session_hash,
};
pub use client::{
    AttachClient, AttachEvent, AttachReader, AttachWriter, DEFAULT_RPC_TIMEOUT,
    DEFAULT_START_TIMEOUT, DEFAULT_STOP_TIMEOUT, DaemonClient, EventSubscription, StopOutcome,
    ensure_running, ensure_running_with_env, probe_daemon, spawn_detached_daemon,
    spawn_detached_daemon_with_env, stop_daemon,
};
pub use delivery::{
    BLOCKED_REFUSED_REASON, DEFAULT_DELIVERY_QUIET_MS, DEFAULT_DELIVERY_TIMEOUT_MS,
    DUPLICATE_IGNORED_REASON, DraftActivity, DraftObservation, DraftWait, IdempotencyCache,
    MAX_DELIVERY_IDEMPOTENCY_KEYS, draft_remaining_wait, is_user_typing_draft, next_delivery_id,
};
pub use error::CoreError;
pub use files::{
    ATTACHMENTS_DIR_NAME, AtomicTempFile, DEFAULT_ATTACHMENT_MAX_BYTES, ExactReplaceOutcome,
    FILE_EXIT_CODE_AMBIGUOUS_MATCH, FILE_EXIT_CODE_AMBIGUOUS_PATH,
    FILE_EXIT_CODE_ATTACHMENT_TOO_LARGE, FILE_EXIT_CODE_CHECKSUM_MISMATCH,
    FILE_EXIT_CODE_INTERRUPTED, FILE_EXIT_CODE_NOT_FOUND, FILE_EXIT_CODE_SOURCE_CHANGED,
    FILE_EXIT_CODE_TARGET_EXISTS, FileOpRequest, FileOpResponse, FileReadMeta, FileReadResult,
    FileRemoteError, FileReplaceResult, FileWorkflowError, FileWriteResult, MAX_DIFF_LINES,
    MAX_PREVIEW_TEXT_BYTES, OverwritePreview, ReplaceOrPreview, StagedAttachment, WELLS_TMP_PREFIX,
    WriteOptions, WriteOrPreview, apply_exact_replace, build_overwrite_preview,
    check_remote_supports_file_ops, generate_unified_diff, hash_file_sha256, is_wells_temp_file,
    local_read_file, local_replace_file, local_stage_attachment_from_reader,
    local_write_file_bytes, local_write_file_from_reader, resolve_attachment_staging_dir,
    sanitize_attachment_filename, shell_escape_path, shell_escape_str, validate_expected_sha256,
    validate_file_path,
};
pub use first_message::{FirstMessageState, first_message_state};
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
pub use layout_store::{LayoutStore, SHARED_LAYOUT_FILE};
pub use logrotate::{
    DEFAULT_LOG_ROTATE_INTERVAL, DEFAULT_LOG_ROTATE_KEEP, DEFAULT_LOG_ROTATE_THRESHOLD_BYTES,
    LogRotationPolicy, RotationOutcome, rotate_if_needed, rotated_log_path,
    spawn_log_rotation_task,
};
pub use machine::{
    DEFAULT_BACKOFF_INITIAL, DEFAULT_BACKOFF_MAX, DEFAULT_BACKOFF_MULTIPLIER,
    DEFAULT_HEALTH_POLL_INTERVAL, DEFAULT_LS_TUNNEL_TIMEOUT, DEFAULT_REMOTE_SOCKET,
    DEFAULT_SSH_BIN, DEFAULT_TUNNEL_ENSURE_TIMEOUT, ENV_WELLS_SSH_BIN,
    ENV_WELLS_TUNNEL_BACKOFF_INITIAL_MS, ENV_WELLS_TUNNEL_BACKOFF_MAX_MS,
    ENV_WELLS_TUNNEL_CONNECT_TIMEOUT_MS, ENV_WELLS_TUNNEL_HEALTH_MS, FederatedSession,
    FederatedSessionList, LOCAL_MACHINE_ALIAS, MACHINES_FILE_NAME, MachineConfig, MachineError,
    MachineHealth, MachineQueryWarning, MachineRegistry, MachineRenameResult, MachineStatus,
    MachineTarget, MachineTunnelHandle, ReconnectBackoff, ResolvedMachineTarget, SshForwardSpec,
    default_local_socket_for_alias, derive_default_alias, ensure_machine_tunnel,
    list_federated_sessions, list_federated_sessions_with_exe, machines_registry_path,
    normalize_path_for_compare, probe_machine_status, resolve_socket_for_target, resolve_ssh_bin,
    safe_remove_stale_socket, stop_machine_tunnel, tunnel_backoff_from_env,
    tunnel_connect_timeout_from_env, tunnel_health_interval_from_env, tunnel_log_path,
    tunnel_pid_path, validate_local_socket_not_reserved, validate_local_socket_path,
    validate_machine_alias, validate_remote_socket, validate_ssh_host,
};
pub use machine_mgmt::{
    CompatibilityReport, CompatibilityStatus, DEFAULT_REMOTE_UPGRADE_CMD,
    DEFAULT_SSH_CONNECT_TIMEOUT_SECS, ENV_WELLS_SSH_CONFIG, LoginOptions, LoginOutcome,
    LoginReport, MAX_SSH_INCLUDE_DEPTH, MAX_UPGRADE_CMD_LEN, SshConfigHost, SshExecOutput,
    SshExecSpec, SshFailureKind, UpgradeOptions, UpgradeOutcome, UpgradePlan, UpgradeReport,
    build_ssh_exec_spec, build_upgrade_plan, check_machine_compatibility, classify_ssh_failure,
    default_ssh_config_path, discover_ssh_hosts, evaluate_remote_compatibility,
    extract_host_key_fingerprint, login_machine, parse_semver_triple, parse_ssh_config,
    parse_wells_version_output, run_ssh_command_cancellable, upgrade_machine,
    validate_upgrade_command,
};
pub use notify::{
    DEFAULT_NOTIFICATION_COOLDOWN, ENV_WELLS_DISABLE_NOTIFICATIONS, ENV_WELLS_NOTIFY_COOLDOWN_MS,
    ENV_WELLS_NOTIFY_ON_DONE, MacOsNotifier, MockNotifier, NotificationConfig,
    NotificationDispatcher, NotificationFilter, NotificationPayload, Notifier,
    escape_applescript_string, format_osascript_command, spawn_notification_listener,
};
pub use osc_recovery::{
    ENV_OSC7577_TOKEN, MAX_OSC_RECOVERY_PAYLOAD_LEN, Osc7577Update, OscRecoveryEvent,
    OscRecoveryScanner, Sha256Hasher, compute_osc7577_mac, decode_base64, decode_osc7577_argv,
    encode_base64, generate_osc7577_token, parse_osc7_payload, parse_osc7577_payload,
    percent_decode_path, sha256, sha256_hex, verify_osc7577_mac,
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
pub use recovery::{
    ENV_WELLS_DISABLE_AUTO_RECOVERY, Osc7577Hint, RECOVERY_DIR_NAME,
    RECOVERY_RECORD_SCHEMA_VERSION, RecoveryDecision, RecoveryPlan, RecoveryRecord, RecoveryScan,
    RecoveryStore, RecoveryValidationContext, auto_recovery_disabled_from_env,
    contains_shell_metachar, is_shell_interpreter_wrapper, is_valid_recovery_hash,
    parse_command_tokens, recovery_dir, recovery_record_path, resolve_executable_in_path,
    resolve_recovery_record, scan_recovery_records, validate_builtin_agent_resume_argv,
    validate_recovery_plan, validate_recovery_plan_with,
};
pub use server::{DaemonServer, DaemonState, DispatchOutcome, ShutdownHandle};
pub use session::{
    ATTACH_OUTPUT_CAPACITY, AttachSession, DEFAULT_KILL_GRACE_MS, DEFAULT_WAIT_CONDITIONS,
    EVENT_BUS_CAPACITY, LabelFilter, MAX_LABEL_KEY_LEN, MAX_LABEL_VALUE_LEN, SessionManager,
    TargetCandidate, TargetLookupPolicy, event_matches_filter, format_short_address,
    is_process_group_alive, labels_match_filters, match_wait_conditions, parse_label_filter,
    parse_label_kv, parse_short_address, resolve_target_candidates, resolve_target_in,
    validate_label_key, validate_label_value, validate_labels,
};
pub use statefile::{is_temp_state_file, read_json, write_json_atomic};
pub use stuck::{
    DEFAULT_STUCK_THRESHOLD_SECS, DetectedPrompt, ENV_STUCK_SECS, STUCK_TRAILING_LINES,
    detect_interactive_prompt, parse_stuck_threshold, should_infer_needs_you,
    stuck_threshold_from_env, sweep_interval_for_threshold,
};
pub use supervision::{
    CompiledOutputCondition, DEFAULT_PARENT_NOTIFY_ENABLED, DEFAULT_SUPERVISE_CONDITIONS,
    MAX_MATCHED_LINE_CHARS, MAX_PARENT_NOTIFY_REASON_CHARS, ParentNotificationDispatcher,
    ParentNotificationKind, SuperviseDecision, build_progress_report, classify_child_status,
    evaluate_supervision, extract_last_non_empty_line, extract_process_exit, format_child_label,
    format_parent_notification_text, is_child_failed, next_supervision_id,
    parent_notification_for_status_change, parent_notification_idempotency_key,
    sanitize_single_line, summarize_interrupt_report,
};
pub use team::{
    DEFAULT_HANDOFF_LINES, ENV_WELLS_TEAMS_CONFIG_DIR, GitWorktreeOutcome, HistoryFilter,
    ReviveSpec, ReviveTeamOverride, TEAM_RECORD_SCHEMA_VERSION, TEAMS_DIR_NAME, TeamHierarchy,
    TeamMemberSnapshot, TeamMessage, TeamMessageKind, TeamRecipe, TeamRecipeMember, TeamRecord,
    TeamStore, build_handoff_payload, build_revive_spawn_params, create_git_worktree,
    default_teams_config_dir, filter_history, generate_team_id, git_status_short, load_team_recipe,
    load_team_recipe_from_dir, load_team_recipe_from_path, now_epoch_ms, query_history,
    slugify_team_component, team_messages_path, team_record_path, teams_dir, validate_team_id,
};
pub use templates::{
    AgentTemplate, DEFAULT_TEMPLATE_READY_TIMEOUT_MS, ENV_WELLS_TEMPLATES_DIR, FirstMessageMode,
    FirstMessageOutcome, FirstMessageStatus, LABEL_FIRST_MESSAGE_DETAIL, LABEL_FIRST_MESSAGE_MODE,
    LABEL_FIRST_MESSAGE_STATUS, LABEL_TEMPLATE, TemplateFormat, TemplatePreview, TemplateScope,
    TemplateSummary, compose_first_message, default_personal_templates_dir, discover_templates,
    load_template, matches_ready_pattern, parse_json_template, parse_markdown_template,
    project_templates_dir, render_template_preview, render_template_preview_with_registry,
    validate_template_name,
};
pub use transport::{
    CancelRequest, DEFAULT_CANCEL_GRACE_MS, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_STREAM_CHUNK_BYTES,
    EXIT_CODE_CANCELLED as TRANSPORT_EXIT_CODE_CANCELLED,
    EXIT_CODE_DISCONNECTED as TRANSPORT_EXIT_CODE_DISCONNECTED,
    EXIT_CODE_INVALID_COMMAND as TRANSPORT_EXIT_CODE_INVALID_COMMAND,
    EXIT_CODE_PROTOCOL_ERROR as TRANSPORT_EXIT_CODE_PROTOCOL_ERROR,
    EXIT_CODE_TIMEOUT as TRANSPORT_EXIT_CODE_TIMEOUT,
    EXIT_CODE_VERSION_MISMATCH as TRANSPORT_EXIT_CODE_VERSION_MISMATCH, ExecExitStatus,
    ExecOutcome, ExecRequest, FRAME_HEADER_LEN, Frame, FrameTag, MAX_FRAME_PAYLOAD_BYTES,
    MAX_TRANSPORT_ARG_BYTES, MAX_TRANSPORT_ARGV_LEN, StdioTransportClient, TRANSPORT_MAGIC,
    TRANSPORT_PROTOCOL_VERSION, TransportError, TransportHello, TransportHelloAck,
    TransportRemoteError, TransportVersionCheck, build_machine_transport_command,
    check_transport_version_compatibility, decode_frame_from_slice, encode_frame,
    exec_local_noninteractive, parse_transport_command_args, read_frame, serve_stdio_transport,
    serve_stdio_transport_with_version, validate_exec_argv, validate_transport_command,
    write_frame,
};
pub use vt::{DEFAULT_SCROLLBACK_LINES, RAW_RING_BUFFER_CAPACITY, RawRingBuffer, TerminalScreen};
pub use wells_protocol::PROTOCOL_VERSION;
