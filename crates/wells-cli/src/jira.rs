//! `wells jira login|status|logout` (F58, ADR-0038): site config in the Wells config dir,
//! API token only in the macOS Keychain, read from stdin and never from argv.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use serde_json::json;
use wells_core::jira::{
    JiraConfig, JiraEnv, JiraFlavor, JiraSession, KEYCHAIN_SERVICE, acli_state, config_path,
    load_config, remove_config, save_config, validate_token, verify_token,
};

#[derive(Debug, Subcommand)]
pub enum JiraCommand {
    /// Save the Jira site and keep the API token (read from stdin) in the macOS Keychain.
    Login {
        /// Site URL, e.g. https://your-site.atlassian.net or https://jira.example.com.
        #[arg(long, value_name = "URL")]
        url: String,
        /// Atlassian account email (required for Jira Cloud API tokens).
        #[arg(long, value_name = "EMAIL")]
        email: Option<String>,
        /// `cloud` (email + API token) or `dc` (Data Center personal access token).
        #[arg(long, value_name = "FLAVOR")]
        flavor: Option<String>,
        /// Save without checking the token against the site.
        #[arg(long)]
        no_verify: bool,
    },
    /// Show the Jira site, whether a token is stored, `acli`, and a live check.
    Status {
        #[arg(long)]
        json: bool,
        /// Skip the live check against the site.
        #[arg(long)]
        offline: bool,
    },
    /// Remove the Keychain token and the Jira site config.
    Logout,
}

pub fn run_jira_command(action: JiraCommand) -> ExitCode {
    let env = JiraEnv::default();
    let result = match action {
        JiraCommand::Login {
            url,
            email,
            flavor,
            no_verify,
        } => login(&env, &url, email.as_deref(), flavor.as_deref(), no_verify),
        JiraCommand::Status { json, offline } => status(&env, json, offline),
        JiraCommand::Logout => logout(&env),
    };
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("wells jira: {message}");
            ExitCode::FAILURE
        }
    }
}

fn config_dir(env: &JiraEnv) -> Result<PathBuf, String> {
    env.config_dir
        .clone()
        .ok_or_else(|| "cannot find the Wells config dir: set HOME or WELLS_CONFIG_DIR".to_owned())
}

fn read_hidden_line() -> Result<String, String> {
    let fd = libc::STDIN_FILENO;
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `saved` is a valid termios buffer and `fd` is the process's stdin.
    let has_tty = unsafe { libc::tcgetattr(fd, &mut saved) } == 0;
    if has_tty {
        let mut quiet = saved;
        quiet.c_lflag &= !libc::ECHO;
        // SAFETY: `quiet` is a copy of the current settings with echo turned off.
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) };
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if has_tty {
        // SAFETY: restores the settings read above.
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &saved) };
        eprintln!();
    }
    read.map_err(|err| format!("cannot read the token: {err}"))?;
    Ok(line.trim().to_owned())
}

fn read_token() -> Result<String, String> {
    if std::io::stdin().is_terminal() {
        eprint!("Jira API token (input hidden): ");
        let _ = std::io::stderr().flush();
    }
    let token = read_hidden_line()?;
    validate_token(&token)?;
    Ok(token)
}

fn login(
    env: &JiraEnv,
    url: &str,
    email: Option<&str>,
    flavor: Option<&str>,
    no_verify: bool,
) -> Result<ExitCode, String> {
    let flavor = flavor.map(JiraFlavor::parse).transpose()?;
    let config = JiraConfig::new(url, flavor, email)?;
    let dir = config_dir(env)?;
    let token = read_token()?;
    let user = if no_verify {
        None
    } else {
        Some(verify_token(env, &config, &token).map_err(|err| err.summary())?)
    };
    env.keychain.store(&config.keychain_account(), &token)?;
    let path = save_config(&dir, &config)?;
    let who = user.map_or_else(String::new, |me| format!(" as {}", me.display_name));
    println!(
        "Logged in to {} ({}){who}",
        config.base_url,
        config.flavor.as_str()
    );
    println!("config   {}", path.display());
    println!(
        "token    macOS Keychain, service {KEYCHAIN_SERVICE}, account {}",
        config.keychain_account()
    );
    Ok(ExitCode::SUCCESS)
}

fn live_check(env: &JiraEnv) -> Result<String, String> {
    let session = JiraSession::connect(env).map_err(|err| err.summary())?;
    if !session.can_write() {
        return Ok(format!("ok via {}", session.source_label()));
    }
    let me = session.myself().map_err(|err| err.summary())?;
    Ok(format!(
        "ok as {} via {}",
        me.display_name,
        session.source_label()
    ))
}

fn status(env: &JiraEnv, as_json: bool, offline: bool) -> Result<ExitCode, String> {
    let dir = config_dir(env)?;
    let config = load_config(&dir)?;
    let token_stored = match &config {
        Some(config) => env.keychain.read(&config.keychain_account())?.is_some(),
        None => false,
    };
    let acli = acli_state(env);
    let check = (!offline).then(|| live_check(env));
    let usable = check
        .as_ref()
        .map_or(config.is_some() && token_stored, Result::is_ok);
    if as_json {
        let value = json!({
            "configured": config.is_some(),
            "config_path": config_path(&dir),
            "base_url": config.as_ref().map(|c| c.base_url.clone()),
            "flavor": config.as_ref().map(|c| c.flavor.as_str()),
            "email": config.as_ref().and_then(|c| c.email.clone()),
            "token_stored": token_stored,
            "acli": acli.map(|logged_in| if logged_in { "logged_in" } else { "not_logged_in" }),
            "check": check.as_ref().map(|r| match r {
                Ok(text) => json!({"ok": true, "detail": text}),
                Err(text) => json!({"ok": false, "detail": text}),
            }),
        });
        println!("{value:#}");
    } else {
        print_status(config.as_ref(), token_stored, acli, check.as_ref());
    }
    Ok(if usable {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn print_status(
    config: Option<&JiraConfig>,
    token_stored: bool,
    acli: Option<bool>,
    check: Option<&Result<String, String>>,
) {
    match config {
        Some(c) => {
            println!("site     {} ({})", c.base_url, c.flavor.as_str());
            if let Some(email) = &c.email {
                println!("email    {email}");
            }
            println!(
                "token    {}",
                if token_stored {
                    "stored in the Keychain"
                } else {
                    "missing: run `wells jira login`"
                }
            );
        }
        None => println!("site     not set up: run `wells jira login --url <site>`"),
    }
    let acli = match acli {
        Some(true) => "installed, logged in (used for reads)",
        Some(false) => "installed, not logged in",
        None => "not installed",
    };
    println!("acli     {acli}");
    match check {
        Some(Ok(text)) => println!("check    {text}"),
        Some(Err(text)) => println!("check    {text}"),
        None => println!("check    skipped (--offline)"),
    }
}

fn logout(env: &JiraEnv) -> Result<ExitCode, String> {
    let dir = config_dir(env)?;
    let Some(config) = load_config(&dir).ok().flatten() else {
        let removed = remove_config(&dir)?;
        println!(
            "{}",
            if removed {
                "Removed the Jira config"
            } else {
                "Not logged in to Jira"
            }
        );
        return Ok(ExitCode::SUCCESS);
    };
    let deleted = env.keychain.delete(&config.keychain_account())?;
    remove_config(&dir)?;
    println!("Logged out of {}", config.base_url);
    println!(
        "token    {}",
        if deleted {
            "removed from the Keychain"
        } else {
            "was not in the Keychain"
        }
    );
    Ok(ExitCode::SUCCESS)
}
