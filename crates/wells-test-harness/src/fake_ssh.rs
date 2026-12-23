use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::stub_exec::write_script;

#[derive(Debug, Clone)]
pub struct FakeSsh {
    pub bin: PathBuf,
    pub argv_log: PathBuf,
    pub hang_pid: PathBuf,
}

const BODY: &str = r#"printf '%s\037' "$@" >> '@LOG@'
printf '\n' >> '@LOG@'
dest=""
cmd=""
seen=0
for a in "$@"; do
  if [ "$seen" = 2 ]; then cmd="$cmd$a"; continue; fi
  if [ "$seen" = 1 ]; then dest="$a"; seen=2; continue; fi
  [ "$a" = "--" ] && seen=1
done
case "$dest" in
  auth@*) echo "$dest: Permission denied (publickey)." >&2; exit 255 ;;
  offline@*) echo "ssh: connect to host lab port 22: Connection refused" >&2; exit 255 ;;
  newkey@*) echo "No ED25519 host key is known for lab and you have requested strict checking." >&2
            echo "Host key verification failed." >&2; exit 255 ;;
  changed@*) echo "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@" >&2
             echo "Host key verification failed." >&2; exit 255 ;;
  hang@*) echo $$ > '@PID@'; exec sleep 30 ;;
  linux@*) PATH='@UNAME@/linux':$PATH; export PATH ;;
  intel@*) PATH='@UNAME@/intel':$PATH; export PATH ;;
esac
[ -n "$cmd" ] || exit 0
@ENV@HOME='@HOME@' exec /bin/sh -c "$cmd""#;

fn write_fake_uname(dir: &Path, flavor: &str, reply: &str) -> Result<()> {
    let dir = dir.join(flavor);
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {:?}", dir))?;
    let body = format!(
        "case \"$1\" in -s) echo {os} ;; -m) echo {arch} ;; *) echo {os} {arch} ;; esac",
        os = reply.split(' ').next().unwrap_or_default(),
        arch = reply.split(' ').nth(1).unwrap_or_default()
    );
    write_script(&dir, "uname", &body)?;
    Ok(())
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

impl FakeSsh {
    pub fn write(bin_dir: &Path, remote_home: &Path) -> Result<Self> {
        Self::write_with_env(bin_dir, remote_home, &[])
    }

    pub fn write_with_env(
        bin_dir: &Path,
        remote_home: &Path,
        env: &[(&str, &str)],
    ) -> Result<Self> {
        let argv_log = bin_dir.join("ssh-argv.log");
        let hang_pid = bin_dir.join("ssh-hang.pid");
        fs::create_dir_all(remote_home)
            .with_context(|| format!("failed to create {:?}", remote_home))?;
        let uname_dir = bin_dir.join("fake-uname");
        write_fake_uname(&uname_dir, "linux", "Linux x86_64")?;
        write_fake_uname(&uname_dir, "intel", "Darwin x86_64")?;
        let exports: String = env
            .iter()
            .map(|(key, value)| format!("export {key}={}\n", shell_quote(value)))
            .collect();
        let body = BODY
            .replace("@ENV@", &exports)
            .replace("@UNAME@", &uname_dir.to_string_lossy())
            .replace("@LOG@", &argv_log.to_string_lossy())
            .replace("@PID@", &hang_pid.to_string_lossy())
            .replace("@HOME@", &remote_home.to_string_lossy());
        let bin = write_script(bin_dir, "ssh", &body)?;
        Ok(Self {
            bin,
            argv_log,
            hang_pid,
        })
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(&self.argv_log)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                line.split('\u{1f}')
                    .filter(|arg| !arg.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .collect()
    }

    pub fn hang_pid(&self) -> Option<u32> {
        fs::read_to_string(&self.hang_pid).ok()?.trim().parse().ok()
    }
}
