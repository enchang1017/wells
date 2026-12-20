//! Fake `kubectl`, `docker`, `lsof` and `open` for Dev Tools tests (F57). Each records its argv
//! (tab separated, one call per line) and answers from fixture files; a `<tool>.mode` file
//! switches it to `forbidden`, `unreachable` or `hang` (`exec /bin/sleep`). Never touches a real
//! cluster, Docker daemon or kubeconfig.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::stub_exec::write_script;

pub const FAKE_SECRET: &str = "hunter2-very-secret";
pub const FAKE_TOKEN: &str = "abcdefghijklmnopqrstuvwxyz012345";

#[derive(Debug, Clone)]
pub struct FakeDevTools {
    pub bin: PathBuf,
    pub fixtures: PathBuf,
    pub kubeconfig: PathBuf,
    pub home: PathBuf,
}

fn tool_script(fixtures: &Path, tool: &str, errors: &[(&str, &str)]) -> String {
    let fix = fixtures.display();
    let modes: String = errors
        .iter()
        .map(|(mode, message)| format!("  {mode}) echo '{message}' >&2; exit 1 ;;\n"))
        .collect();
    format!(
        r#"printf '%s\t' "$@" >> '{fix}/{tool}.calls'
printf '\n' >> '{fix}/{tool}.calls'
printf '%s|%s\n' "$KUBECONFIG" "$HOME" >> '{fix}/{tool}.env'
mode=$(/bin/cat '{fix}/{tool}.mode' 2>/dev/null)
case "$mode" in
{modes}  hang) echo $$ > '{fix}/{tool}.pid.tmp'; /bin/mv '{fix}/{tool}.pid.tmp' '{fix}/{tool}.pid'; exec /bin/sleep 30 ;;
esac
key=""
for a in "$@"; do
  case "$a" in -*) ;; *) key="$key${{key:+_}}$a" ;; esac
done
[ -z "$key" ] && key=_
dir='{fix}/{tool}'
if [ -f "$dir/$key.err" ]; then /bin/cat "$dir/$key.err" >&2; exit 1; fi
if [ -f "$dir/$key" ]; then /bin/cat "$dir/$key"; exit 0; fi
echo "error: the fake has no fixture for $key" >&2
exit 1"#
    )
}

fn pod(name: &str, phase: &str, waiting: Option<&str>, restarts: u32) -> String {
    let state = waiting.map_or_else(
        || r#"{"running": {}}"#.to_owned(),
        |reason| format!(r#"{{"waiting": {{"reason": "{reason}"}}}}"#),
    );
    let ready = waiting.is_none();
    format!(
        r#"{{"metadata": {{"name": "{name}", "creationTimestamp": "2026-01-01T00:00:00Z"}},
"spec": {{"containers": [{{"name": "app"}}]}},
"status": {{"phase": "{phase}", "containerStatuses": [{{"name": "app", "ready": {ready}, "restartCount": {restarts}, "state": {state}}}]}}}}"#
    )
}

fn kubectl_fixtures() -> Vec<(&'static str, String)> {
    let pods = format!(
        r#"{{"items": [{}, {}]}}"#,
        pod("api-1", "Running", None, 0),
        pod("worker-1", "Running", Some("CrashLoopBackOff"), 4)
    );
    vec![
        ("config_get-contexts", "dev\nprod\n".to_owned()),
        ("config_current-context", "dev\n".to_owned()),
        ("get_namespaces", r#"{"items": [{"metadata": {"name": "default"}}, {"metadata": {"name": "web"}}]}"#.to_owned()),
        ("get_pods", pods),
        ("get_deployments", r#"{"items": [{"metadata": {"name": "api", "creationTimestamp": "2026-01-01T00:00:00Z"}, "spec": {"replicas": 2}, "status": {"readyReplicas": 1, "updatedReplicas": 2, "availableReplicas": 1}}]}"#.to_owned()),
        ("get_services", r#"{"items": [{"metadata": {"name": "api"}, "spec": {"type": "ClusterIP", "clusterIP": "10.0.0.7", "ports": [{"port": 80, "protocol": "TCP"}]}}]}"#.to_owned()),
        ("get_events", format!(r#"{{"items": [{{"type": "Warning", "reason": "BackOff", "count": 3, "involvedObject": {{"kind": "Pod", "name": "worker-1"}}, "message": "Back-off restarting; token={FAKE_TOKEN}", "lastTimestamp": "2026-01-01T00:00:00Z"}}]}}"#)),
        ("get_secrets", "secret/db-creds\nsecret/tls-cert\n".to_owned()),
        ("describe_pod_api-1", format!("Name: api-1\nContainers:\n  app:\n    Environment:\n      DB_HOST:      db.internal\n      DB_PASSWORD:  {FAKE_SECRET}\n    Mounts:\n      /data from data (rw)\n")),
        ("logs_api-1", format!("started\nGET /health Authorization: Bearer {FAKE_TOKEN}\nconnecting with password={FAKE_SECRET}\nready\n")),
    ]
}

fn docker_fixtures() -> Vec<(&'static str, String)> {
    vec![
        ("ps", r#"{"ID":"3f2a9c","Image":"postgres:16","Names":"db","Status":"Up 2 hours","Ports":"0.0.0.0:5432->5432/tcp"}"#.to_owned() + "\n"),
        ("logs_3f2a9c", format!("database system is ready\nuser=app password={FAKE_SECRET}\n")),
        ("inspect_3f2a9c", format!(r#"[{{"Id":"3f2a9c","Config":{{"Env":["POSTGRES_PASSWORD={FAKE_SECRET}","PGDATA=/var/lib/postgresql/data"]}}}}]"#)),
    ]
}

const LSOF_OUT: &str = "COMMAND   PID USER   FD   TYPE DEVICE SIZE/OFF NODE NAME\nnode     4242 dev   21u  IPv4 0x1      0t0  TCP 127.0.0.1:3000 (LISTEN)\npostgres 4343 dev    7u  IPv6 0x2      0t0  TCP *:5432 (LISTEN)\nsshd     4444 dev    3u  IPv4 0x3      0t0  TCP 10.1.2.3:2222 (LISTEN)\n";

impl FakeDevTools {
    /// Writes the fakes under `root/devtools-fakes` with a healthy two-context cluster.
    pub fn create(root: &Path) -> Result<Self> {
        let base = root.join("devtools-fakes");
        let fake = Self {
            bin: base.join("bin"),
            fixtures: base.join("fix"),
            kubeconfig: base.join("kubeconfig.yaml"),
            home: base.join("home"),
        };
        fs::create_dir_all(&fake.home).context("fake home")?;
        fs::write(
            &fake.kubeconfig,
            "apiVersion: v1\nkind: Config\ncurrent-context: dev\n",
        )
        .context("kubeconfig")?;
        let kube_errors = [
            (
                "forbidden",
                "Error from server (Forbidden): pods is forbidden: User \"dev@example.com\" cannot list resource \"pods\" in API group \"\" in the namespace \"default\"",
            ),
            (
                "unreachable",
                "Unable to connect to the server: dial tcp 10.9.9.9:6443: i/o timeout",
            ),
        ];
        write_script(
            &fake.bin,
            "kubectl",
            &tool_script(&fake.fixtures, "kubectl", &kube_errors),
        )?;
        let docker_errors = [(
            "unreachable",
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
        )];
        write_script(
            &fake.bin,
            "docker",
            &tool_script(&fake.fixtures, "docker", &docker_errors),
        )?;
        write_script(&fake.bin, "lsof", &tool_script(&fake.fixtures, "lsof", &[]))?;
        write_script(&fake.bin, "open", &tool_script(&fake.fixtures, "open", &[]))?;
        for (name, body) in kubectl_fixtures() {
            fake.set_fixture("kubectl", name, &body)?;
        }
        for (name, body) in docker_fixtures() {
            fake.set_fixture("docker", name, &body)?;
        }
        fake.set_fixture("lsof", "_", LSOF_OUT)?;
        Ok(fake)
    }

    /// `PATH` with only the fakes and the system basics.
    #[must_use]
    pub fn search_path(&self) -> String {
        format!("{}:/usr/bin:/bin", self.bin.display())
    }

    /// Answer for argv whose non-flag words joined by `_` equal `key` (`_` when there are none).
    pub fn set_fixture(&self, tool: &str, key: &str, body: &str) -> Result<()> {
        let dir = self.fixtures.join(tool);
        fs::create_dir_all(&dir).context("fixture dir")?;
        fs::write(dir.join(key), body).context("fixture")
    }

    /// Makes `key` fail with `stderr` (for example RBAC on one resource).
    pub fn set_error(&self, tool: &str, key: &str, stderr: &str) -> Result<()> {
        let dir = self.fixtures.join(tool);
        fs::create_dir_all(&dir).context("fixture dir")?;
        fs::write(dir.join(format!("{key}.err")), stderr).context("error fixture")
    }

    /// `forbidden`, `unreachable`, `hang`, or `ok` to clear.
    pub fn set_mode(&self, tool: &str, mode: &str) -> Result<()> {
        fs::create_dir_all(&self.fixtures).context("fixtures")?;
        fs::write(self.fixtures.join(format!("{tool}.mode")), mode).context("mode")
    }

    /// Every argv the fake received, in order.
    #[must_use]
    pub fn calls(&self, tool: &str) -> Vec<Vec<String>> {
        fs::read_to_string(self.fixtures.join(format!("{tool}.calls")))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                line.split('\t')
                    .filter(|a| !a.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .collect()
    }

    /// `KUBECONFIG|HOME` as each call saw them.
    #[must_use]
    pub fn envs(&self, tool: &str) -> Vec<String> {
        fs::read_to_string(self.fixtures.join(format!("{tool}.env")))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Whether a fake `tool` script is still running, found by its path.
    #[must_use]
    pub fn script_running(&self, tool: &str) -> bool {
        std::process::Command::new("/usr/bin/pgrep")
            .arg("-f")
            .arg(self.bin.join(tool))
            .output()
            .is_ok_and(|out| out.status.success())
    }

    /// Pid of the last `hang` call, once it has started.
    #[must_use]
    pub fn hang_pid(&self, tool: &str) -> Option<u32> {
        fs::read_to_string(self.fixtures.join(format!("{tool}.pid")))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
}
