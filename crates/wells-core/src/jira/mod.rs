//! Jira issue workflows (F58, ADR-0038): site config, Keychain token, bounded `curl`/`acli`
//! calls, issue parsing, branch key detection and confirmed, de-duplicated writes.

mod client;
mod config;
mod http;
mod keychain;
mod model;
mod run;
mod writes;

#[cfg(test)]
mod tests;

pub use client::{DEDUP_PROPERTY, JIRA_TIMEOUT, JiraEnv, JiraSession, acli_state, verify_token};
pub use config::{
    ENV_WELLS_CONFIG_DIR, ENV_WELLS_KEYCHAIN_COMMAND, JIRA_CONFIG_FILE, JiraConfig, JiraFlavor,
    KEYCHAIN_SERVICE, base64, config_path, default_config_dir, host_of, load_config,
    normalize_base_url, remove_config, save_config,
};
pub use http::{
    HttpReply, HttpRequest, JiraError, Method, auth_header, classify_curl_exit, classify_reply,
    curl_config, curl_quote, percent_encode, request_url, split_reply,
};
pub use keychain::{Keychain, validate_token};
pub use model::{
    DEFAULT_JQL, DESCRIPTION_MAX_CHARS, Issue, Myself, SEARCH_LIMIT, StatusCategory, Transition,
    branch_name, clip_chars, description_text, extract_issue_key, first_message, is_issue_key,
    jql_for_query, parse_issue, parse_issue_list, parse_myself, parse_transitions,
};
pub use run::{ToolError, ToolOutput, run_tool};
pub use writes::{
    COMMENT_MAX_CHARS, LEDGER_FILE, LEDGER_MAX_ENTRIES, LedgerState, WriteIntent, WriteLedger,
    WriteOutcome, execute_write,
};
