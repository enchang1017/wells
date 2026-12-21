use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::statusline::claude_capture_path;
use super::{
    QuotaProvider, QuotaSnapshot, parse_antigravity_tail, parse_claude_capture, parse_codex_tail,
    parse_grok_tail,
};

pub const TAIL_BYTES: u64 = 512 * 1024;
const CODEX_DAY_DIRS: usize = 3;
const CODEX_FILES_TRIED: usize = 3;
const AGY_FILES_TRIED: usize = 3;
const CLAUDE_CAPTURE_MAX: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSources {
    pub home: PathBuf,
    pub codex_home: PathBuf,
    pub state_dir: PathBuf,
}

impl LocalSources {
    #[must_use]
    pub fn new(home: &Path, codex_home: Option<&Path>, state_dir: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            codex_home: codex_home.map_or_else(|| home.join(".codex"), Path::to_path_buf),
            state_dir: state_dir.to_path_buf(),
        }
    }

    #[must_use]
    pub fn from_env(state_dir: &Path) -> Option<Self> {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
        let codex = std::env::var_os("CODEX_HOME").filter(|h| !h.is_empty());
        Some(Self::new(
            Path::new(&home),
            codex.as_deref().map(Path::new),
            state_dir,
        ))
    }

    #[must_use]
    pub fn codex_sessions(&self) -> PathBuf {
        self.codex_home.join("sessions")
    }

    #[must_use]
    pub fn grok_log(&self) -> PathBuf {
        self.home.join(".grok").join("logs").join("unified.jsonl")
    }

    #[must_use]
    pub fn antigravity_logs(&self) -> PathBuf {
        self.home
            .join(".gemini")
            .join("antigravity-cli")
            .join("log")
    }

    #[must_use]
    pub fn claude_capture(&self) -> PathBuf {
        claude_capture_path(&self.state_dir)
    }

    #[must_use]
    pub fn local_source(&self, provider: QuotaProvider) -> Option<PathBuf> {
        match provider {
            QuotaProvider::Claude => Some(self.claude_capture()),
            QuotaProvider::Codex => Some(self.codex_sessions()),
            QuotaProvider::Antigravity => Some(self.antigravity_logs()),
            QuotaProvider::Grok => Some(self.grok_log()),
            QuotaProvider::Gemini | QuotaProvider::Cursor => None,
        }
    }

    fn config_marker(&self, provider: QuotaProvider) -> PathBuf {
        match provider {
            QuotaProvider::Claude => self.home.join(".claude"),
            QuotaProvider::Codex => self.codex_home.clone(),
            QuotaProvider::Antigravity => self.home.join(".gemini").join("antigravity-cli"),
            QuotaProvider::Gemini => self.home.join(".gemini").join("settings.json"),
            QuotaProvider::Grok => self.home.join(".grok"),
            QuotaProvider::Cursor => self.home.join(".cursor").join("cli-config.json"),
        }
    }
}

fn on_path(search_path: Option<&OsStr>, binary: &str) -> bool {
    search_path.is_some_and(|paths| {
        std::env::split_paths(paths).any(|dir| {
            let candidate = dir.join(binary);
            candidate.is_file()
                && fs::metadata(&candidate)
                    .map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0)
                    .unwrap_or(false)
        })
    })
}

#[must_use]
pub fn installed_providers(
    sources: &LocalSources,
    search_path: Option<&OsStr>,
) -> BTreeSet<QuotaProvider> {
    QuotaProvider::ALL
        .into_iter()
        .filter(|p| sources.config_marker(*p).exists() || on_path(search_path, p.binary()))
        .collect()
}

pub fn read_tail(path: &Path, max_bytes: u64) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(max_bytes);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(usize::try_from(len - start).unwrap_or(0));
    file.take(max_bytes).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn sorted_dirs_desc(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(dir)
        .map(|it| {
            it.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    dirs.reverse();
    dirs
}

fn newest_codex_day_dirs(sessions: &Path) -> Vec<PathBuf> {
    let mut days = Vec::new();
    for year in sorted_dirs_desc(sessions) {
        for month in sorted_dirs_desc(&year) {
            for day in sorted_dirs_desc(&month) {
                days.push(day);
                if days.len() >= CODEX_DAY_DIRS {
                    return days;
                }
            }
        }
    }
    days
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn files_by_mtime(dirs: &[PathBuf], keep: impl Fn(&str) -> bool) -> Vec<(SystemTime, PathBuf)> {
    let mut files: Vec<(SystemTime, PathBuf)> = dirs
        .iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flat_map(|it| it.filter_map(Result::ok))
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(OsStr::to_str).is_some_and(&keep))
        .filter_map(|p| Some((modified(&p)?, p)))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files
}

#[must_use]
pub fn local_utc_offset(at: i64) -> i64 {
    let time: libc::time_t = at;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&time, &mut tm).is_null() };
    if ok { tm.tm_gmtoff } else { 0 }
}

#[derive(Debug, Clone)]
struct CachedFile {
    modified: SystemTime,
    len: u64,
    snapshot: Option<QuotaSnapshot>,
}

#[derive(Debug)]
pub struct LocalReader {
    sources: LocalSources,
    cache: HashMap<PathBuf, CachedFile>,
    reads: usize,
}

impl LocalReader {
    #[must_use]
    pub fn new(sources: LocalSources) -> Self {
        Self {
            sources,
            cache: HashMap::new(),
            reads: 0,
        }
    }

    #[must_use]
    pub const fn sources(&self) -> &LocalSources {
        &self.sources
    }

    #[must_use]
    pub const fn file_reads(&self) -> usize {
        self.reads
    }

    pub fn read_all(&mut self, now: i64) -> BTreeMap<QuotaProvider, QuotaSnapshot> {
        let mut found = BTreeMap::new();
        let offset = local_utc_offset(now);
        let readers: [(QuotaProvider, Option<QuotaSnapshot>); 4] = [
            (QuotaProvider::Claude, self.read_claude()),
            (QuotaProvider::Codex, self.read_codex()),
            (QuotaProvider::Grok, self.read_grok()),
            (
                QuotaProvider::Antigravity,
                self.read_antigravity(now, offset),
            ),
        ];
        for (provider, snapshot) in readers {
            if let Some(snapshot) = snapshot {
                found.insert(provider, snapshot);
            }
        }
        found
    }

    fn cached(
        &mut self,
        path: &Path,
        max_bytes: u64,
        parse: impl FnOnce(&str) -> Option<QuotaSnapshot>,
    ) -> Option<QuotaSnapshot> {
        let meta = fs::metadata(path).ok()?;
        let stamp = (meta.modified().ok()?, meta.len());
        if let Some(hit) = self.cache.get(path)
            && (hit.modified, hit.len) == stamp
        {
            return hit.snapshot.clone();
        }
        self.reads += 1;
        let snapshot = read_tail(path, max_bytes).ok().and_then(|t| parse(&t));
        self.cache.insert(
            path.to_path_buf(),
            CachedFile {
                modified: stamp.0,
                len: stamp.1,
                snapshot: snapshot.clone(),
            },
        );
        snapshot
    }

    fn read_claude(&mut self) -> Option<QuotaSnapshot> {
        let path = self.sources.claude_capture();
        self.cached(&path, CLAUDE_CAPTURE_MAX, parse_claude_capture)
    }

    fn read_codex(&mut self) -> Option<QuotaSnapshot> {
        let days = newest_codex_day_dirs(&self.sources.codex_sessions());
        let files = files_by_mtime(&days, |name| {
            name.starts_with("rollout-") && name.ends_with(".jsonl")
        });
        files
            .into_iter()
            .take(CODEX_FILES_TRIED)
            .find_map(|(_, path)| self.cached(&path, TAIL_BYTES, parse_codex_tail))
    }

    fn read_grok(&mut self) -> Option<QuotaSnapshot> {
        let path = self.sources.grok_log();
        self.cached(&path, TAIL_BYTES, parse_grok_tail)
    }

    fn read_antigravity(&mut self, now: i64, offset: i64) -> Option<QuotaSnapshot> {
        let dir = self.sources.antigravity_logs();
        let files = files_by_mtime(&[dir], |name| {
            name == "cli.log" || (name.starts_with("cli-") && name.ends_with(".log"))
        });
        files
            .into_iter()
            .take(AGY_FILES_TRIED)
            .find_map(|(_, path)| {
                self.cached(&path, TAIL_BYTES, |text| {
                    parse_antigravity_tail(text, now, offset)
                })
            })
    }
}
