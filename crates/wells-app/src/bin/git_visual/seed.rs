//! Seeds isolated git repositories for the Git view capture.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, ensure};

const DAY: i64 = 86_400;

pub struct Seeded {
    pub repo: PathBuf,
    pub conflict: PathBuf,
    pub env: Vec<(String, String)>,
}

struct Git {
    env: Vec<(String, String)>,
    clock: std::cell::Cell<i64>,
}

impl Git {
    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new("/usr/bin/git");
        command.current_dir(dir).args(args).env_clear();
        command.envs(self.env.iter().map(|(k, v)| (k, v)));
        command
    }

    fn run(&self, dir: &Path, args: &[&str]) -> Result<String> {
        let output = self.command(dir, args).output().context("run git")?;
        ensure!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn tick(&self, days: i64) -> String {
        self.clock.set(self.clock.get() + days * DAY / 3);
        format!("@{} +0000", self.clock.get())
    }

    fn commit(
        &self,
        dir: &Path,
        who: (&str, &str),
        file: &str,
        body: &str,
        message: &str,
    ) -> Result<()> {
        let path = dir.join(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, body)?;
        self.run(dir, &["add", "-A"])?;
        self.commit_staged(dir, who, message)
    }

    fn commit_staged(&self, dir: &Path, who: (&str, &str), message: &str) -> Result<()> {
        let date = self.tick(1);
        let mut command = self.command(dir, &["commit", "-q", "-m", message]);
        command
            .env("GIT_AUTHOR_NAME", who.0)
            .env("GIT_AUTHOR_EMAIL", who.1)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date);
        let output = command.output()?;
        ensure!(output.status.success(), "commit {message}: {output:?}");
        Ok(())
    }

    fn merge(&self, dir: &Path, branches: &[&str], message: &str) -> Result<()> {
        let date = self.tick(1);
        let mut args = vec!["merge", "-q", "--no-ff", "-m", message];
        args.extend(branches);
        let output = self
            .command(dir, &args)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .output()?;
        ensure!(output.status.success(), "merge {branches:?}: {output:?}");
        Ok(())
    }
}

const ANN: (&str, &str) = ("Ann Lee", "ann@example.com");
const BOB: (&str, &str) = ("Bob Chen", "bob@example.com");
const CY: (&str, &str) = ("Cy Park", "cy@example.com");

fn app_source(version: &str, extra: &str) -> String {
    let lines: Vec<String> = (1..=40)
        .map(|i| match i {
            3 => format!("const VERSION: &str = \"{version}\";"),
            20 => format!("fn render() {{ {extra} }}"),
            i => format!("// line {i} of the app"),
        })
        .collect();
    lines.join("\n") + "\n"
}

fn early_history(git: &Git, repo: &Path) -> Result<()> {
    git.commit(repo, ANN, "README.md", "# Demo\n", "Initial commit")?;
    let app = app_source("0.1", "");
    git.commit(repo, ANN, "src/app.rs", &app, "Add the CLI skeleton")?;
    for (i, who) in [BOB, CY, ANN, BOB].iter().enumerate() {
        let file = format!("src/mod{i}.rs");
        let message = format!("Add module {i} with its tests");
        git.commit(repo, *who, &file, "pub fn f() {}\n", &message)?;
    }
    git.run(repo, &["tag", "v0.1"])?;
    git.run(repo, &["switch", "-q", "-c", "feature/login"])?;
    git.commit(
        repo,
        BOB,
        "src/login.rs",
        "fn login() {}\n",
        "Add the login form",
    )?;
    let validated = "fn login() { validate(); }\n";
    git.commit(
        repo,
        BOB,
        "src/login.rs",
        validated,
        "Validate passwords before sending",
    )?;
    git.run(repo, &["switch", "-q", "main"])?;
    let readme = "# Demo\n\nA tiny demo.\n";
    git.commit(repo, CY, "README.md", readme, "Fix a typo in the README")?;
    git.merge(repo, &["feature/login"], "Merge branch 'feature/login'")
}

fn history(git: &Git, repo: &Path) -> Result<()> {
    early_history(git, repo)?;
    git.run(repo, &["switch", "-q", "-c", "fix/crash"])?;
    git.commit(
        repo,
        CY,
        "src/refs.rs",
        "fn refs() {}\n",
        "Guard against empty refs",
    )?;
    git.run(repo, &["switch", "-q", "main"])?;
    git.run(repo, &["switch", "-q", "-c", "feature/graph"])?;
    git.commit(
        repo,
        ANN,
        "src/graph.rs",
        "fn graph() {}\n",
        "Draft the commit graph",
    )?;
    git.run(repo, &["switch", "-q", "main"])?;
    let app = app_source("1.0", "");
    git.commit(repo, BOB, "src/app.rs", &app, "Bump the version to 1.0")?;
    git.run(repo, &["tag", "-a", "-m", "Release 1.0", "v1.0"])?;
    git.run(repo, &["switch", "-q", "feature/graph"])?;
    let curved = "fn graph() { curve(); }\n";
    git.commit(repo, ANN, "src/graph.rs", curved, "Curve the merge lines")?;
    git.run(repo, &["switch", "-q", "main"])?;
    git.merge(repo, &["fix/crash"], "Merge branch 'fix/crash'")
}

fn docs_octopus(git: &Git, repo: &Path) -> Result<()> {
    for name in ["docs/install", "docs/usage"] {
        git.run(repo, &["switch", "-q", "-c", name, "main"])?;
        let file = format!("{name}.md");
        git.commit(repo, CY, &file, "text\n", &format!("Write {name}"))?;
    }
    git.run(repo, &["switch", "-q", "main"])?;
    git.merge(
        repo,
        &["docs/install", "docs/usage"],
        "Merge the docs branches",
    )?;
    git.run(repo, &["branch", "-q", "-D", "docs/install", "docs/usage"])?;
    Ok(())
}

fn more_history(git: &Git, repo: &Path, origin: &Path) -> Result<()> {
    docs_octopus(git, repo)?;
    git.run(
        repo,
        &["remote", "add", "origin", &origin.display().to_string()],
    )?;
    git.run(
        repo,
        &["push", "-q", "-u", "origin", "main", "feature/graph"],
    )?;
    git.run(repo, &["switch", "-q", "feature/graph"])?;
    let colored = "fn graph() { curve(); color(); }\n";
    git.commit(repo, ANN, "src/graph.rs", colored, "Color every lane")?;
    git.run(repo, &["switch", "-q", "-c", "release/1.1", "main"])?;
    git.commit(
        repo,
        BOB,
        "NOTES.md",
        "1.1\n",
        "Prepare the 1.1 release notes",
    )?;
    git.run(repo, &["switch", "-q", "main"])?;
    let app = app_source("1.1", "draw();");
    git.commit(repo, ANN, "src/app.rs", &app, "Polish the toolbar")?;
    let faster = "pub fn f() { g(); }\n";
    git.commit(repo, CY, "src/mod0.rs", faster, "Speed up module loading")?;
    git.run(repo, &["tag", "v1.1-rc1"])?;
    Ok(())
}

fn dirty_tree(git: &Git, repo: &Path) -> Result<()> {
    std::fs::write(repo.join("src/mod1.rs"), "pub fn f() { stash_me(); }\n")?;
    git.run(
        repo,
        &["stash", "push", "-q", "-m", "experiment with lane colors"],
    )?;
    std::fs::write(
        repo.join("src/app.rs"),
        app_source("1.2-dev", "draw(); animate();"),
    )?;
    std::fs::write(
        repo.join("README.md"),
        "# Demo\n\nA tiny demo.\n\nSee docs/.\n",
    )?;
    git.run(repo, &["add", "README.md"])?;
    std::fs::write(repo.join("src/new_panel.rs"), "fn panel() {}\n")?;
    std::fs::write(repo.join("src/mod2.rs"), "pub fn f() { h(); }\n")?;
    Ok(())
}

fn conflict_repo(git: &Git, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    git.run(dir, &["init", "-q", "-b", "main"])?;
    git.commit(
        dir,
        ANN,
        "config.toml",
        "color = \"blue\"\nsize = 1\n",
        "Add the config",
    )?;
    git.run(dir, &["switch", "-q", "-c", "theme"])?;
    git.commit(
        dir,
        BOB,
        "config.toml",
        "color = \"green\"\nsize = 1\n",
        "Use a green theme",
    )?;
    git.run(dir, &["switch", "-q", "main"])?;
    git.commit(
        dir,
        ANN,
        "config.toml",
        "color = \"red\"\nsize = 1\n",
        "Use a red theme",
    )?;
    git.commit(dir, ANN, "notes.txt", "n\n", "Write notes")?;
    let status = git.command(dir, &["merge", "-q", "theme"]).output()?;
    ensure!(
        !status.status.success(),
        "the merge should stop with a conflict"
    );
    Ok(())
}

/// Builds the demo repository (branches, merges, an octopus merge, tags, a pushed origin, a
/// stash and a dirty tree) and a second repository stopped in a merge conflict.
pub fn seed(root: &Path) -> Result<Seeded> {
    let home = root.join("home");
    std::fs::create_dir_all(&home)?;
    let config = root.join("gitconfig");
    std::fs::write(
        &config,
        "[user]\n\tname = Demo\n\temail = demo@example.com\n[init]\n\tdefaultBranch = main\n[commit]\n\tgpgsign = false\n",
    )?;
    let env = vec![
        ("HOME".to_owned(), home.display().to_string()),
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("GIT_CONFIG_GLOBAL".to_owned(), config.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
        ("LC_ALL".to_owned(), "C".to_owned()),
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let git = Git {
        env: env.clone(),
        clock: std::cell::Cell::new(i64::try_from(now)? - 12 * DAY),
    };
    let repo = root.join("demo");
    let origin = root.join("origin.git");
    std::fs::create_dir_all(&repo)?;
    std::fs::create_dir_all(&origin)?;
    git.run(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    git.run(&repo, &["init", "-q", "-b", "main"])?;
    history(&git, &repo)?;
    more_history(&git, &repo, &origin)?;
    dirty_tree(&git, &repo)?;
    let conflict = root.join("conflict");
    conflict_repo(&git, &conflict)?;
    let app_env = env
        .into_iter()
        .filter(|(k, _)| k.starts_with("GIT_") || k == "HOME")
        .collect();
    Ok(Seeded {
        repo,
        conflict,
        env: app_env,
    })
}
