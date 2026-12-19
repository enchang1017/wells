use std::time::Duration;

use serde_json::json;

use super::*;

fn cloud() -> JiraConfig {
    JiraConfig::new("https://acme.atlassian.net/", None, Some("me@acme.io")).expect("cloud")
}

fn dc() -> JiraConfig {
    JiraConfig::new("https://jira.acme.io", Some(JiraFlavor::DataCenter), None).expect("dc")
}

#[test]
fn site_urls_are_normalized_and_flavor_is_inferred() {
    let config = cloud();
    assert_eq!(config.base_url, "https://acme.atlassian.net");
    assert_eq!(config.flavor, JiraFlavor::Cloud);
    assert_eq!(config.keychain_account(), "me@acme.io@acme.atlassian.net");
    assert_eq!(
        config.browse_url("AB-1"),
        "https://acme.atlassian.net/browse/AB-1"
    );
    assert_eq!(dc().keychain_account(), "jira.acme.io");
    assert_eq!(
        JiraFlavor::infer("https://jira.corp.example/jira"),
        JiraFlavor::DataCenter
    );
    assert!(normalize_base_url("http://127.0.0.1:8080/").is_ok());
    for bad in [
        "http://jira.acme.io",
        "ftp://x",
        "acme.atlassian.net",
        "https://a b",
        "https://u:p@x.io",
        "https://x.io/?a=1",
        "",
    ] {
        assert!(normalize_base_url(bad).is_err(), "{bad}");
    }
    assert!(JiraConfig::new("https://acme.atlassian.net", None, None).is_err());
    assert!(JiraConfig::new("https://jira.acme.io", None, Some("not-an-email")).is_err());
    assert_eq!(JiraFlavor::parse("DC"), Ok(JiraFlavor::DataCenter));
    assert_eq!(JiraFlavor::parse("data-center"), Ok(JiraFlavor::DataCenter));
    assert!(JiraFlavor::parse("bitbucket").is_err());
    assert_eq!(host_of("https://u@h.io:443/x"), Some("h.io"));
}

#[test]
fn config_round_trips_with_private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("wells-jira-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(load_config(&dir), Ok(None));
    let path = save_config(&dir, &cloud()).expect("save");
    let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(load_config(&dir), Ok(Some(cloud())));
    std::fs::write(&path, "{not json").expect("corrupt");
    assert!(
        load_config(&dir)
            .expect_err("corrupt")
            .contains("not valid Jira config")
    );
    assert_eq!(remove_config(&dir), Ok(true));
    assert_eq!(remove_config(&dir), Ok(false));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn base64_matches_rfc_4648_vectors() {
    for (raw, encoded) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("me@x.io:tok", "bWVAeC5pbzp0b2s="),
    ] {
        assert_eq!(base64(raw.as_bytes()), encoded);
    }
}

#[test]
fn issue_keys_are_found_in_branch_names() {
    for (branch, key) in [
        ("ABC-123-fix-login", Some("ABC-123")),
        ("feat/WEL2-7", Some("WEL2-7")),
        ("bugfix/PROJ-42_cleanup", Some("PROJ-42")),
        ("main", None),
        ("abc-123", None),
        ("A-1", None),
        ("XABC-12x", None),
        ("v1-2", None),
        ("release-2024", None),
        ("hotfix-OPS-9", Some("OPS-9")),
    ] {
        assert_eq!(extract_issue_key(branch).as_deref(), key, "{branch}");
    }
    assert!(is_issue_key("AB-1"));
    assert!(!is_issue_key("AB-1/../x"));
    assert!(!is_issue_key("AB-"));
}

#[test]
fn branch_names_use_key_and_a_bounded_slug() {
    assert_eq!(
        branch_name("AB-1", "Fix login: crash on 2FA!"),
        "AB-1-fix-login-crash-on-2fa"
    );
    assert_eq!(branch_name("AB-1", "日本語"), "AB-1");
    let long = branch_name("AB-1", &"word ".repeat(40));
    assert!(long.len() <= "AB-1-".len() + 41, "{long}");
    assert!(!long.ends_with('-'));
}

#[test]
fn queries_become_default_key_or_text_jql() {
    assert_eq!(jql_for_query("  "), DEFAULT_JQL);
    assert_eq!(jql_for_query("ab-12"), "key = AB-12");
    assert_eq!(
        jql_for_query(r#"login "bug" \ x"#),
        r#"text ~ "login \"bug\" \\ x" ORDER BY updated DESC"#
    );
    assert_eq!(percent_encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
}

fn v3_issue() -> serde_json::Value {
    json!({
        "key": "AB-1",
        "self": "https://acme.atlassian.net/rest/api/3/issue/10001",
        "fields": {
            "summary": "Fix login",
            "status": {"name": "In Progress", "statusCategory": {"key": "indeterminate"}},
            "assignee": {"displayName": "Ada"},
            "issuetype": {"name": "Bug"},
            "description": {"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "Steps"}, {"type": "hardBreak"}, {"type": "text", "text": "1. open"}]},
                {"type": "bulletList", "content": [{"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "crash"}]}]}]}
            ]}
        }
    })
}

#[test]
fn issues_parse_from_v3_adf_and_v2_text() {
    let issue = parse_issue(&v3_issue()).expect("v3");
    assert_eq!(issue.label(), "AB-1 · Fix login · In Progress");
    assert_eq!(issue.category, StatusCategory::InProgress);
    assert_eq!(issue.assignee.as_deref(), Some("Ada"));
    assert_eq!(issue.description, "Steps\n1. open\ncrash");
    assert_eq!(issue.site.as_deref(), Some("https://acme.atlassian.net"));
    let v2 = json!({"key": "OPS-9", "fields": {"summary": "x", "description": "line\r\nnext  ", "status": {"name": "Done", "statusCategory": {"key": "done"}}}});
    let issue = parse_issue(&v2).expect("v2");
    assert_eq!(
        (issue.description.as_str(), issue.category, issue.assignee),
        ("line\nnext", StatusCategory::Done, None)
    );
    let long =
        json!({"key": "OPS-1", "fields": {"description": "x".repeat(DESCRIPTION_MAX_CHARS + 10)}});
    let issue = parse_issue(&long).expect("long");
    assert!(issue.description_clipped);
    assert_eq!(issue.description.chars().count(), DESCRIPTION_MAX_CHARS + 1);
    assert_eq!(issue.status, "Unknown");
    assert!(parse_issue(&json!({"fields": {}})).is_err());
}

#[test]
fn lists_transitions_myself_and_errors_parse() {
    let list = parse_issue_list(&json!({"issues": [v3_issue(), v3_issue()]})).expect("list");
    assert_eq!(list.len(), 2);
    assert_eq!(
        parse_issue_list(&json!([v3_issue()])).expect("array").len(),
        1
    );
    assert!(parse_issue_list(&json!({"total": 0})).is_err());
    let transitions = parse_transitions(&json!({"transitions": [{"id": "31", "name": "Done", "to": {"name": "Closed"}}, {"name": "broken"}]})).expect("t");
    assert_eq!(
        transitions,
        vec![Transition {
            id: "31".into(),
            name: "Done".into(),
            to_status: "Closed".into()
        }]
    );
    let me = parse_myself(&json!({"displayName": "Ada", "accountId": "5b10"})).expect("me");
    assert_eq!(me.account_id.as_deref(), Some("5b10"));
    assert!(parse_myself(&json!({})).is_err());
}

#[test]
fn curl_config_carries_auth_on_stdin_and_quotes_bodies() {
    let request = HttpRequest::send(
        Method::Post,
        "/rest/api/2/issue/AB-1/comment",
        json!({"body": "say \"hi\"\nnow \\ ok"}),
    );
    let text = curl_config(&cloud(), "tok123", &request, Duration::from_secs(10));
    assert!(text.contains(&format!(
        "header = \"Authorization: Basic {}\"",
        base64(b"me@acme.io:tok123")
    )));
    assert!(text.contains("url = \"https://acme.atlassian.net/rest/api/2/issue/AB-1/comment\""));
    assert!(text.contains("request = \"POST\""));
    assert!(
        text.contains(r#"data-binary = "{\"body\":\"say \\\"hi\\\"\\nnow \\\\ ok\"}""#),
        "{text}"
    );
    assert!(text.contains("max-time = 10"));
    let get = HttpRequest::get("/rest/api/2/search").param("jql", "key = AB-1");
    let text = curl_config(&dc(), "pat", &get, Duration::from_secs(3));
    assert!(text.contains("Authorization: Bearer pat"));
    assert!(text.contains("search?jql=key%20%3D%20AB-1"));
    assert!(!text.contains("Content-Type"));
    assert_eq!(curl_quote("a\u{7}b\tc"), "\"ab\\tc\"");
}

#[test]
fn replies_and_curl_exits_are_classified() {
    let reply = |status, body: &str| HttpReply {
        status,
        body: body.to_owned(),
    };
    assert_eq!(
        split_reply("{}\n__WELLS_HTTP_STATUS__:204"),
        Some(reply(204, "{}"))
    );
    assert_eq!(split_reply("no marker"), None);
    assert_eq!(classify_reply(&reply(204, "")), Ok(None));
    assert_eq!(
        classify_reply(&reply(200, "{\"a\":1}")),
        Ok(Some(json!({"a": 1})))
    );
    let denied = classify_reply(&reply(
        403,
        r#"{"errorMessages":["You cannot edit"],"errors":{}}"#,
    ));
    assert_eq!(
        denied,
        Err(JiraError::NoPermission("You cannot edit".into()))
    );
    assert!(
        matches!(classify_reply(&reply(401, "")), Err(JiraError::NotAuthenticated(m)) if m == "HTTP 401")
    );
    assert!(matches!(
        classify_reply(&reply(404, "{}")),
        Err(JiraError::NotFound(_))
    ));
    let bad = classify_reply(&reply(400, r#"{"errors":{"assignee":"bad user"}}"#));
    assert_eq!(bad, Err(JiraError::Failed("assignee: bad user".into())));
    assert!(matches!(
        classify_reply(&reply(200, "<html>")),
        Err(JiraError::Failed(_))
    ));
    let timeout = Duration::from_secs(4);
    assert_eq!(
        classify_curl_exit(Some(28), "", timeout),
        JiraError::TimedOut(4)
    );
    assert!(matches!(
        classify_curl_exit(Some(7), "refused", timeout),
        JiraError::Network(_)
    ));
    assert!(matches!(
        classify_curl_exit(Some(3), "bad url", timeout),
        JiraError::Failed(_)
    ));
    assert!(
        JiraError::TimedOut(1).is_uncertain()
            && !JiraError::NoPermission(String::new()).is_uncertain()
    );
    for err in [
        JiraError::NotConfigured,
        JiraError::NoToken,
        JiraError::NotAuthenticated("x".into()),
    ] {
        assert!(err.summary().contains("wells jira login"), "{err}");
    }
}

#[test]
fn write_previews_and_dedup_ids_are_stable_per_preview() {
    let assign = WriteIntent::AssignToMe { key: "AB-1".into() };
    assert_eq!(assign.preview(Some("Ada")), "Assign AB-1 to Ada");
    let transition = WriteIntent::Transition {
        key: "AB-1".into(),
        id: "31".into(),
        name: "Start".into(),
        to_status: "In Progress".into(),
    };
    assert_eq!(
        transition.preview(None),
        "Move AB-1 with “Start” to In Progress"
    );
    let comment = WriteIntent::comment("AB-1", "  done \n").expect("comment");
    assert_eq!(comment.preview(None), "Comment on AB-1:\ndone");
    assert!(WriteIntent::comment("AB-1", " ").is_err());
    assert!(WriteIntent::comment("AB-1", &"x".repeat(COMMENT_MAX_CHARS + 1)).is_err());
    assert_eq!(comment.dedup_id("n1"), comment.dedup_id("n1"));
    assert_ne!(comment.dedup_id("n1"), comment.dedup_id("n2"));
    assert_ne!(assign.dedup_id("n1"), comment.dedup_id("n1"));
    assert!(comment.dedup_id("n1").starts_with("wells-"));
}

#[test]
fn ledger_persists_and_stays_bounded() {
    let dir = std::env::temp_dir().join(format!("wells-jira-ledger-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = WriteLedger::default_path(&dir);
    let session_less = WriteLedger::open(Some(&path));
    assert_eq!(session_less.state("x"), None);
    let mut ledger = WriteLedger::open(Some(&path));
    ledger.test_set("a", Some(LedgerState::Pending));
    ledger.test_set("b", Some(LedgerState::Sent));
    let reopened = WriteLedger::open(Some(&path));
    assert_eq!(
        (reopened.state("a"), reopened.state("b")),
        (Some(LedgerState::Pending), Some(LedgerState::Sent))
    );
    for i in 0..LEDGER_MAX_ENTRIES + 5 {
        ledger.test_set(&format!("k{i}"), Some(LedgerState::Sent));
    }
    assert_eq!(ledger.state("a"), None);
    assert_eq!(
        ledger.state(&format!("k{}", LEDGER_MAX_ENTRIES + 4)),
        Some(LedgerState::Sent)
    );
    ledger.test_set("b", None);
    assert_eq!(ledger.state("b"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tokens_are_validated_before_reaching_the_keychain() {
    assert!(validate_token("ATATT3x-abc_123=").is_ok());
    for bad in ["", "a b", "a\"b", "a\\b", "a\nb"] {
        assert!(validate_token(bad).is_err(), "{bad:?}");
    }
    assert!(validate_token(&"x".repeat(9000)).is_err());
}

#[test]
fn first_message_carries_key_title_url_and_description() {
    let issue = parse_issue(&v3_issue()).expect("issue");
    let message = first_message(&issue, Some("https://acme.atlassian.net/browse/AB-1"));
    assert!(message.starts_with("Work on Jira issue AB-1: Fix login\nIssue: https://acme.atlassian.net/browse/AB-1\nStatus: In Progress"));
    assert!(message.ends_with("Description:\nSteps\n1. open\ncrash"));
}
