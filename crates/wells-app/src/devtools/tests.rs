use std::time::Duration;

use serde_json::json;

use super::config::{validate_link_url, validate_log_path};
use super::kube::{contexts_argv, current_context_argv};
use super::redact::{redact_describe, redact_inspect, redact_line};
use super::resources::{parse_df, parse_sysctl, parse_vm_stat};
use super::runner::{docker_status, kube_status, kubeconfig_paths, local_status};
use super::*;
use crate::review::CancelToken;

const NOW: i64 = 1_766_000_000_000;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

fn iso(ms_before_now: i64) -> String {
    let secs = (NOW - ms_before_now) / 1000;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[test]
fn every_argv_wells_builds_is_on_the_allowlist() {
    let target = KubeTarget::new(Some("prod-eu"), "web");
    let mut built = vec![contexts_argv(), current_context_argv()];
    for resource in [
        "namespaces",
        "pods",
        "deployments",
        "services",
        "events",
        "secrets",
    ] {
        built.push(target.get_argv(resource));
    }
    built.push(target.describe_argv("pod", "api-1"));
    built.push(target.describe_argv("deployment", "api"));
    built.push(target.describe_argv("service", "api"));
    built.push(target.logs_argv("api-1", Some("app"), 200));
    built.push(KubeTarget::new(None, "").logs_argv("api-1", None, 5000));
    for argv in &built {
        check_argv(Tool::Kubectl, argv).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
    }
    assert!(
        built[2..]
            .iter()
            .all(|a| a.contains(&"--context=prod-eu".to_owned())
                || !a.iter().any(|w| w.starts_with("--context")))
    );
    assert_eq!(target.get_argv("secrets").last().unwrap(), "--output=name");
    assert!(
        KubeTarget::new(None, "")
            .get_argv("pods")
            .contains(&"--namespace=default".to_owned())
    );
    for fixed in [
        (Tool::Lsof, &policy::LSOF_ARGS[..]),
        (Tool::Ps, &policy::PS_ARGS[..]),
        (Tool::Sysctl, &policy::SYSCTL_ARGS[..]),
        (Tool::Df, &policy::DF_ARGS[..]),
        (Tool::VmStat, &[][..]),
    ] {
        check_argv(fixed.0, &argv(fixed.1)).expect("fixed argv");
    }
    for docker in [
        argv(&["ps", policy::DOCKER_PS_FORMAT]),
        argv(&["logs", "--tail=100", "3f2a9c"]),
        argv(&["inspect", "web_1"]),
    ] {
        check_argv(Tool::Docker, &docker).expect("docker argv");
    }
}

#[test]
fn mutating_or_escaping_kubectl_commands_are_refused() {
    let refused: &[&[&str]] = &[
        &["apply", "--filename=x.yaml"],
        &["delete", "pod", "api-1"],
        &["exec", "api-1", "sh"],
        &["port-forward", "api-1", "8080"],
        &["edit", "deployment", "api"],
        &["scale", "deployment", "api"],
        &["rollout", "restart", "deployment/api"],
        &["config", "use-context", "prod"],
        &["config", "view"],
        &["config", "set-context", "x"],
        &["get", "secrets", "--output=json"],
        &["get", "secrets", "--output=yaml"],
        &["get", "secret", "db", "--output=jsonpath={.data}"],
        &["get", "pods"],
        &["get", "configmaps", "--output=json"],
        &["describe", "secret", "db"],
        &["describe", "pod", "-n"],
        &["logs", "api-1", "-f"],
        &["logs", "api-1", "--follow=true"],
        &["logs", "api-1", "--tail=0"],
        &["logs", "api-1", "--tail=999999"],
        &["get", "pods", "--output=json", "--kubeconfig=/tmp/x"],
        &["get", "pods", "--output=json", "--as=admin"],
        &["get", "pods", "--output=json", "--token=abc"],
        &["get", "pods", "--output=json", "--server=https://x"],
        &[
            "get",
            "pods",
            "--output=json",
            "--namespace=a",
            "--namespace=b",
        ],
        &["get", "pods", "--output=json", "--namespace=Bad_NS"],
        &["get", "pods", "--output=json", "--request-timeout=0s"],
        &["get", "pods", "--output", "json"],
        &["get", "namespaces", "--output=json", "--namespace=x"],
        &["get", "pods", "--output=json", "--context=-x"],
        &["logs", "API"],
        &[],
    ];
    for words in refused {
        assert!(
            check_argv(Tool::Kubectl, &argv(words)).is_err(),
            "{words:?} must be refused"
        );
    }
    assert!(check_argv(Tool::Kubectl, &argv(&["get", "pods\n", "--output=json"])).is_err());
}

#[test]
fn mutating_docker_and_local_commands_are_refused() {
    let docker: &[&[&str]] = &[
        &["ps"],
        &["ps", "--all", policy::DOCKER_PS_FORMAT],
        &["rm", "web"],
        &["stop", "web"],
        &["kill", "web"],
        &["exec", "web", "sh"],
        &["run", "alpine"],
        &["logs", "--follow=true", "web"],
        &["logs", "-f", "web"],
        &["inspect", "--format={{.Config.Env}}", "web"],
        &["inspect", "-x"],
    ];
    for words in docker {
        assert!(check_argv(Tool::Docker, &argv(words)).is_err(), "{words:?}");
    }
    assert!(check_argv(Tool::Lsof, &argv(&["-nP", "-iTCP"])).is_err());
    assert!(check_argv(Tool::Ps, &argv(&["-ef"])).is_err());
    assert!(check_argv(Tool::Df, &argv(&["-k", "/Users"])).is_err());
    assert!(check_argv(Tool::VmStat, &argv(&["1"])).is_err());
}

#[test]
fn refused_and_missing_tools_never_start_a_process() {
    let env = DevToolsEnv {
        search_path: String::new(),
        home: None,
        kubeconfig: None,
        timeout: Duration::from_secs(1),
        max_bytes: 1024,
    };
    let cancel = CancelToken::default();
    assert!(matches!(
        run_tool(&env, Tool::Kubectl, &argv(&["delete", "pod", "x"]), &cancel),
        Err(ToolFailure::Refused(_))
    ));
    assert_eq!(
        run_tool(&env, Tool::Ps, &argv(&policy::PS_ARGS), &cancel),
        Err(ToolFailure::NotInstalled)
    );
    cancel.cancel();
    assert_eq!(
        run_tool(&env, Tool::Ps, &argv(&policy::PS_ARGS), &cancel),
        Err(ToolFailure::Cancelled)
    );
    assert_eq!(
        load_contexts(&env, &CancelToken::default()),
        Err(SourceStatus::NoTool("kubectl".to_owned()))
    );
}

#[test]
fn kubeconfig_lookup_follows_kubeconfig_then_home() {
    let home = std::path::Path::new("/home/dev");
    assert_eq!(
        kubeconfig_paths(None, Some(home)),
        vec![home.join(".kube/config")]
    );
    assert_eq!(
        kubeconfig_paths(Some("/a/one:/b/two"), Some(home)),
        vec![
            std::path::PathBuf::from("/a/one"),
            std::path::PathBuf::from("/b/two")
        ]
    );
    assert!(kubeconfig_paths(Some("  "), None).is_empty());
}

fn exited(stderr: &str) -> ToolFailure {
    ToolFailure::Exited {
        code: Some(1),
        stderr: stderr.to_owned(),
    }
}

#[test]
fn kubectl_and_docker_failures_become_grey_states() {
    let cases = [
        (
            "Error from server (Forbidden): pods is forbidden: User \"dev\" cannot list resource \"pods\"",
            "forbidden",
        ),
        (
            "error: You must be logged in to the server (Unauthorized)",
            "forbidden",
        ),
        (
            "error: no configuration has been provided, try setting KUBERNETES_MASTER",
            "no_config",
        ),
        (
            "error: context \"gone\" was not found for specified context: gone",
            "no_config",
        ),
        (
            "Unable to connect to the server: dial tcp 10.0.0.1:6443: i/o timeout",
            "unreachable",
        ),
        (
            "The connection to the server localhost:8080 was refused",
            "unreachable",
        ),
        ("error: something odd", "failed"),
    ];
    for (stderr, key) in cases {
        assert_eq!(kube_status(&exited(stderr)).key(), key, "{stderr}");
    }
    assert_eq!(
        kube_status(&ToolFailure::TimedOut(Duration::from_secs(10))).key(),
        "unreachable"
    );
    assert_eq!(
        kube_status(&ToolFailure::Cancelled),
        SourceStatus::Cancelled
    );
    assert_eq!(
        kube_status(&ToolFailure::NotInstalled).key(),
        "not_installed"
    );
}

#[test]
fn docker_and_local_failures_become_grey_states_without_leaking_secrets() {
    assert_eq!(
        docker_status(&exited(
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?"
        ))
        .key(),
        "unreachable"
    );
    assert_eq!(
        docker_status(&exited("permission denied while trying to connect")).key(),
        "forbidden"
    );
    assert_eq!(local_status(&ToolFailure::TooLarge, "lsof").key(), "failed");
    let leaked = kube_status(&exited("error: token=abcdef1234567890 rejected"));
    assert!(!leaked.message().contains("abcdef1234567890"), "{leaked:?}");
    assert!(SourceStatus::Disabled.message().contains("Nothing runs"));
}

fn pod_json() -> serde_json::Value {
    json!({"items": [
        {"metadata": {"name": "api-1", "creationTimestamp": iso(3 * 3_600_000)},
         "spec": {"containers": [{"name": "app"}, {"name": "sidecar"}]},
         "status": {"phase": "Running", "containerStatuses": [
            {"name": "app", "ready": true, "restartCount": 2, "state": {"running": {}}},
            {"name": "sidecar", "ready": false, "restartCount": 5,
             "state": {"waiting": {"reason": "CrashLoopBackOff"}}}]}},
        {"metadata": {"name": "old-1", "creationTimestamp": iso(90_000),
                      "deletionTimestamp": iso(1000)},
         "spec": {"containers": [{"name": "app"}]},
         "status": {"phase": "Running"}},
        {"metadata": {"name": "evicted-1", "creationTimestamp": iso(5 * 86_400_000)},
         "spec": {"containers": [{"name": "app"}]},
         "status": {"phase": "Failed", "reason": "Evicted"}}
    ]})
}

#[test]
fn pods_show_status_ready_restarts_and_age_like_kubectl() {
    let pods = parse_pods(&pod_json(), NOW);
    assert_eq!(pods.len(), 3);
    assert_eq!(pods[0].name, "api-1");
    assert_eq!(pods[0].ready, "1/2");
    assert_eq!(pods[0].status, "CrashLoopBackOff");
    assert_eq!(pods[0].restarts, 7);
    assert_eq!(pods[0].age, "3h");
    assert_eq!(pods[0].containers, vec!["app", "sidecar"]);
    assert_eq!(pods[1].status, "Terminating");
    assert_eq!(pods[1].age, "90s");
    assert_eq!(pods[2].status, "Evicted");
    assert_eq!(pods[2].age, "5d");
    assert!(parse_pods(&json!({"kind": "List"}), NOW).is_empty());
}

#[test]
fn deployments_services_namespaces_and_secret_names_parse() {
    let deployments = parse_deployments(
        &json!({"items": [{"metadata": {"name": "api", "creationTimestamp": iso(600_000)},
            "spec": {"replicas": 3},
            "status": {"readyReplicas": 2, "updatedReplicas": 3, "availableReplicas": 2}}]}),
        NOW,
    );
    assert_eq!(deployments[0].ready, "2/3");
    assert_eq!(deployments[0].up_to_date, 3);
    assert_eq!(deployments[0].age, "10m");
    let services = parse_services(
        &json!({"items": [
            {"metadata": {"name": "api"}, "spec": {"type": "NodePort", "clusterIP": "10.0.0.7",
              "ports": [{"port": 80, "nodePort": 30080, "protocol": "TCP"}, {"port": 53, "protocol": "UDP"}]}},
            {"metadata": {"name": "headless"}, "spec": {"type": "ClusterIP", "clusterIP": "None"}}]}),
        NOW,
    );
    assert_eq!(services[0].ports, "80:30080/TCP,53/UDP");
    assert_eq!(services[0].age, "-");
    assert_eq!(services[1].ports, "<none>");
    assert_eq!(
        parse_namespaces(
            &json!({"items": [{"metadata": {"name": "default"}}, {"metadata": {"name": "web"}}]})
        ),
        vec!["default", "web"]
    );
    assert_eq!(
        parse_secret_names("secret/db-creds\nsecret/tls\n\n"),
        vec!["db-creds", "tls"]
    );
}

#[test]
fn events_are_newest_first_capped_and_redacted() {
    let mut items = Vec::new();
    for i in 0..60 {
        items.push(json!({"type": if i == 59 { "Warning" } else { "Normal" },
            "reason": "Pulled", "count": i,
            "involvedObject": {"kind": "Pod", "name": format!("p-{i}")},
            "message": format!("pulled with password=hunter{i}secret"),
            "lastTimestamp": iso((60 - i) * 1000)}));
    }
    let events = parse_events(&json!({"items": items}), NOW);
    assert_eq!(events.len(), kube::MAX_EVENTS);
    assert_eq!(events[0].object, "Pod/p-59");
    assert_eq!(events[0].kind, "Warning");
    assert_eq!(events[0].age, "1s");
    assert!(events.iter().all(|e| !e.message.contains("hunter")));
    assert_eq!(events.last().unwrap().count, 10);
}

#[test]
fn ages_read_like_kubectl() {
    assert_eq!(format_age(NOW, None), "-");
    assert_eq!(format_age(NOW, Some(NOW + 5000)), "0s");
    assert_eq!(format_age(NOW, Some(NOW - 119_000)), "119s");
    assert_eq!(format_age(NOW, Some(NOW - 7_100_000)), "118m");
    assert_eq!(format_age(NOW, Some(NOW - 2 * 86_400_000)), "2d");
}

#[test]
fn describe_output_masks_environment_values_and_secret_patterns() {
    let raw = "Name: api-1\nContainers:\n  app:\n    Image: api:1\n    Environment:\n      DB_HOST:      db.internal\n      DB_PASSWORD:  <set to the key 'password' in secret 'db'>  Optional: false\n      API_TOKEN:    s3cr3t-value\n      POD_IP:        (v1:status.podIP)\n    Mounts:\n      /data from data (rw)\nAnnotations: auth=Bearer abcdefghijklmnopqrstuvwxyz\n";
    let shown = redact_describe(raw);
    assert!(!shown.contains("db.internal"), "{shown}");
    assert!(!shown.contains("s3cr3t-value"));
    assert!(shown.contains("DB_HOST:  [REDACTED]"));
    assert!(shown.contains("DB_PASSWORD:"));
    assert!(shown.contains("(v1:status.podIP)"));
    assert!(shown.contains("/data from data (rw)"));
    assert!(shown.contains("Image: api:1"));
    assert!(!shown.contains("abcdefghijklmnopqrstuvwxyz"));
}

#[test]
fn log_lines_and_inspect_output_are_redacted() {
    let line = redact_line(
        "GET / Authorization: Bearer eyJhbGciOiJIUzI1.eyJzdWIiOiIxMjM0.c2lnbmF0dXJlMTIz ok",
    );
    assert!(!line.contains("eyJzdWIiOiIxMjM0"), "{line}");
    assert!(!redact_line("connecting with password=hunter2").contains("hunter2"));
    assert_eq!(
        redact_line(&"x".repeat(5000)).chars().count(),
        redact::MAX_LINE_CHARS
    );
    let inspect = redact_inspect(
        r#"[{"Id":"abc","Config":{"Env":["PATH=/usr/bin","DATABASE_URL=postgres://u:pw@db/x","EMPTY"]}}]"#,
    );
    assert!(inspect.contains("PATH=[REDACTED]"));
    assert!(inspect.contains("DATABASE_URL=[REDACTED]"));
    assert!(!inspect.contains("pw@db"));
    assert!(!redact_inspect("not json token=abcdef123456").contains("abcdef123456"));
}

#[test]
fn listening_ports_dedupe_and_know_which_open_in_a_browser() {
    let raw = "COMMAND     PID USER   FD   TYPE             DEVICE SIZE/OFF NODE NAME\n\
postgres    501 dev    7u  IPv6 0x1      0t0  TCP [::1]:5432 (LISTEN)\n\
postgres    501 dev    8u  IPv4 0x2      0t0  TCP 127.0.0.1:5432 (LISTEN)\n\
node        777 dev   21u  IPv4 0x3      0t0  TCP *:3000 (LISTEN)\n\
Google\\x20  900 dev   30u  IPv4 0x4      0t0  TCP 192.168.1.5:7000 (LISTEN)\n\
garbage line\n";
    let ports = parse_lsof(raw);
    assert_eq!(ports.len(), 3);
    assert_eq!(ports[0].port, 3000);
    assert!(ports[0].local_http());
    assert_eq!(ports[1].port, 5432);
    assert_eq!(ports[1].addresses, vec!["[::1]", "127.0.0.1"]);
    assert_eq!(ports[2].command, "Google ");
    assert!(!ports[2].local_http());
    assert_eq!(localhost_url(3000), "http://localhost:3000");
}

#[test]
fn docker_ps_lines_parse_and_bad_ids_are_dropped() {
    let raw = r#"{"ID":"3f2a9c","Image":"postgres:16","Names":"db","Status":"Up 2 hours","Ports":"0.0.0.0:5432->5432/tcp"}
{"ID":"-rm","Image":"x","Names":"evil","Status":"Up"}
not json"#;
    let containers = parse_docker_ps(raw);
    assert_eq!(containers.len(), 1);
    assert_eq!(containers[0].name, "db");
    assert_eq!(containers[0].ports, "0.0.0.0:5432->5432/tcp");
}

fn proc(pid: u32, ppid: u32, cpu: f32, command: &str) -> ProcRow {
    ProcRow {
        pid,
        ppid,
        cpu,
        rss_kb: 1024,
        command: command.to_owned(),
    }
}

#[test]
fn ps_table_builds_capped_process_trees() {
    let rows = parse_ps(
        "  1     0   0.0  1000 /sbin/launchd\n 10     1   1,5  2048 /bin/zsh\n 11    10  20.0  4096 /usr/local/bin/node server.js\n 12    11   0.5   512 /bin/sleep\n bad row\n",
    );
    assert_eq!(rows.len(), 4);
    assert!((rows[1].cpu - 1.5).abs() < f32::EPSILON);
    assert_eq!(rows[2].command, "/usr/local/bin/node server.js");
    let tree = process_tree(&rows, 10);
    let shape: Vec<(usize, u32)> = tree.iter().map(|(d, p)| (*d, p.pid)).collect();
    assert_eq!(shape, vec![(0, 10), (1, 11), (2, 12)]);
    assert_eq!(tree[1].1.short_command(), "node server.js");
    assert!(process_tree(&rows, 4242).is_empty());
    let mut wide = vec![proc(100, 1, 0.0, "root")];
    wide.extend((0..300).map(|i| proc(1000 + i, 100, 0.1, "child")));
    assert_eq!(process_tree(&wide, 100).len(), resources::MAX_TREE_NODES);
    let deep: Vec<ProcRow> = (0..20).map(|i| proc(i + 2, i + 1, 0.0, "d")).collect();
    assert_eq!(process_tree(&deep, 2).len(), resources::MAX_TREE_DEPTH + 1);
    let looped = vec![proc(5, 5, 0.0, "self")];
    assert_eq!(process_tree(&looped, 5).len(), 1);
}

#[test]
fn machine_stats_parse_sysctl_vm_stat_and_df() {
    assert_eq!(
        parse_sysctl("10\n34359738368\n"),
        (Some(10), Some(34_359_738_368))
    );
    let vm = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:      1000.\nPages active:     2000.\nPages wired down:    500.\nPages occupied by compressor:    100.\n";
    assert_eq!(parse_vm_stat(vm), Some(2600 * 16384));
    assert_eq!(parse_vm_stat("nonsense"), None);
    let df = "Filesystem   1024-blocks      Used Available Capacity iused ifree %iused  Mounted on\n/dev/disk3s1s1  1000000  10000   400000    3%  1 2 0% /\n";
    assert_eq!(parse_df(df), Some((1_000_000 * 1024, 600_000 * 1024)));
    assert_eq!(format_bytes(1536), "2 KiB");
    assert_eq!(format_bytes(34_359_738_368), "32.0 GiB");
    assert_eq!(format_bytes(500 * 1024 * 1024), "500 MiB");
}

#[test]
fn log_tails_are_bounded_filtered_and_redacted() {
    let dir = std::env::temp_dir().join(format!("w-devtools-unit-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).expect("dir");
    let log = dir.join("daemon.log");
    let mut body = String::new();
    for i in 0..1000 {
        body.push_str(&format!("line {i} token=abcdef{i:06}\n"));
    }
    std::fs::write(&log, &body).expect("log");
    std::fs::write(dir.join(".hidden"), "x").expect("hidden");
    std::fs::write(dir.join("app.log"), "one\nERROR two\n").expect("app");
    let tail = tail_file(&log, 10).expect("tail");
    assert_eq!(tail.len(), 10);
    assert!(tail[9].starts_with("line 999 token=[REDACTED]"), "{tail:?}");
    let files = list_log_files(&dir).expect("list");
    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["app.log", "daemon.log"]);
    let lines = tail_file(&dir.join("app.log"), 50).expect("app tail");
    assert_eq!(filter_lines(&lines, "error"), vec!["ERROR two"]);
    assert_eq!(filter_lines(&lines, "  "), lines);
    assert!(tail_file(&dir.join("sub"), 5).is_err());
    assert!(tail_file(&dir.join("missing.log"), 5).is_err());
    let big = dir.join("big.log");
    std::fs::write(&big, "x".repeat(700 * 1024) + "\nlast\n").expect("big");
    assert_eq!(tail_file(&big, 5).expect("big tail"), vec!["last"]);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

fn assert_entries_are_validated(with: &DevToolsConfig) {
    assert!(with.with_link("api", "https://x.example.com").is_err());
    assert!(with.with_log_file("rel", "logs/api.log").is_err());
    assert!(with.with_link("", "https://x.example.com").is_err());
    for bad in [
        "http://grafana.example.com",
        "https://user:pw@grafana.example.com",
        "javascript:alert(1)",
        "https://",
        "https://a b.com",
        "file:///etc/passwd",
    ] {
        assert!(validate_link_url(bad).is_err(), "{bad}");
    }
    assert!(validate_log_path("/tmp/x\n").is_err());
}

#[test]
fn config_defaults_off_validates_entries_and_recovers_from_bad_files() {
    let dir = std::env::temp_dir().join(format!("w-devtools-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let loaded = load_config(&dir);
    assert!(!loaded.config.kubernetes && !loaded.config.docker);
    assert!(loaded.warning.is_none());
    let base = loaded.config;
    let on = base.with_source(DevSource::Kubernetes, true);
    assert!(!base.kubernetes, "with_source must not mutate");
    assert!(on.enabled(DevSource::Kubernetes) && !on.enabled(DevSource::Docker));
    let with = on
        .with_log_file("api", "/var/log/api.log")
        .and_then(|c| c.with_link("traces", "https://grafana.example.com/explore?x=1"))
        .and_then(|c| c.with_link("local", "http://localhost:16686/search"))
        .expect("entries");
    assert_entries_are_validated(&with);
    save_config(&dir, &with).expect("save");
    let back = load_config(&dir).config;
    assert_eq!(back.version, config::CONFIG_VERSION);
    assert_eq!(back.links.len(), 2);
    assert_eq!(
        back.log_file("api").unwrap().path,
        std::path::PathBuf::from("/var/log/api.log")
    );
    let removed = back.without_entry("traces").expect("remove");
    assert!(removed.link("traces").is_none() && back.link("traces").is_some());
    assert!(back.without_entry("nope").is_err());
    std::fs::write(config_path(&dir), "{broken").expect("corrupt");
    let recovered = load_config(&dir);
    assert!(recovered.warning.unwrap().contains(".corrupt"));
    assert!(dir.join("devtools.json.corrupt").exists());
    std::fs::write(config_path(&dir), r#"{"version": 99, "kubernetes": true}"#).expect("newer");
    let newer = load_config(&dir);
    assert!(!newer.config.kubernetes && newer.warning.is_some());
    assert_eq!(DevSource::parse("K8S"), Ok(DevSource::Kubernetes));
    assert!(DevSource::parse("helm").is_err());
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
