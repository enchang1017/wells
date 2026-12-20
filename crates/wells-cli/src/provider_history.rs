//! `wells history sources|scan|merged|show|forget` (F59, ADR-0043): opt-in, read-only import of
//! Claude Code and Codex session history merged with Wells records.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use serde_json::{Value, json};
use wells_core::provider_history::{
    FolderFilter, HistoryFilter, HistoryRoots, HistoryRow, ImportedSession, PREVIEW_LIMITS,
    Provider, ProviderHistoryIndex, SourceFilter, filter_rows, forget_index, format_utc_minutes,
    load_index, load_preview, merge_rows, rescan_enabled, resume_argv, resume_shell_line,
    set_source_enabled,
};
use wells_core::{AgentRegistry, RuntimePaths, now_epoch_ms, scan_records};

#[derive(Debug, Subcommand)]
pub enum HistoryCommand {
    /// Show imported provider histories, or opt in/out (nothing is read until a source is enabled).
    Sources {
        /// Provider to import: claude or codex (repeatable).
        #[arg(long, value_name = "PROVIDER")]
        enable: Vec<String>,
        /// Provider to stop importing; its index entries are dropped (repeatable).
        #[arg(long, value_name = "PROVIDER")]
        disable: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Re-read enabled provider directories (read-only) and refresh the index.
    Scan {
        #[arg(long)]
        json: bool,
    },
    /// Wells records merged with imported sessions, one row per conversation, newest first.
    Merged {
        /// all, wells or imported.
        #[arg(long, value_name = "SOURCE", default_value = "all")]
        source: String,
        /// claude or codex.
        #[arg(long, value_name = "PROVIDER")]
        provider: Option<String>,
        /// Only sessions in this folder or below it.
        #[arg(long, value_name = "DIR")]
        folder: Option<String>,
        /// Case-insensitive text to search for.
        #[arg(long, value_name = "TEXT")]
        query: Option<String>,
        #[arg(long, short = 'n', value_name = "N")]
        limit: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Read-only, redacted preview of one imported session and its resume command.
    Show {
        /// claude or codex.
        provider: String,
        /// The provider's original session id.
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Forget imported history: delete the index and turn every source off.
    Forget {
        #[arg(long)]
        json: bool,
    },
}

struct Ctx {
    state_dir: PathBuf,
    roots: HistoryRoots,
}

pub fn run_history_command(socket: Option<PathBuf>, action: HistoryCommand) -> ExitCode {
    let ctx = match RuntimePaths::resolve(socket.as_deref()) {
        Ok(paths) => Ctx {
            state_dir: paths.state_dir,
            roots: HistoryRoots::from_env(),
        },
        Err(err) => return fail(&err.to_string()),
    };
    let result = match action {
        HistoryCommand::Sources {
            enable,
            disable,
            json,
        } => sources(&ctx, &enable, &disable).map(|v| (v, json)),
        HistoryCommand::Scan { json } => scan(&ctx).map(|v| (v, json)),
        HistoryCommand::Merged {
            source,
            provider,
            folder,
            query,
            limit,
            json,
        } => merged(&ctx, &source, provider.as_deref(), folder, query, limit).map(|v| (v, json)),
        HistoryCommand::Show { provider, id, json } => {
            show(&ctx, &provider, &id).map(|v| (v, json))
        }
        HistoryCommand::Forget { json } => forget(&ctx).map(|v| (v, json)),
    };
    match result {
        Ok((value, true)) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Ok((value, false)) => {
            print!("{}", value["text"].as_str().unwrap_or_default());
            ExitCode::SUCCESS
        }
        Err(err) => fail(&err),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}

fn sources_text(index: &ProviderHistoryIndex, roots: &HistoryRoots) -> String {
    let mut out = String::new();
    for provider in Provider::ALL {
        let state = index.source(provider);
        let entries = index
            .entries
            .iter()
            .filter(|e| e.provider == provider)
            .count();
        let status = if state.enabled { "on " } else { "off" };
        out.push_str(&format!(
            "{:<12} {status}  {entries:>5} sessions  {}{}\n",
            provider.label(),
            roots.root(provider).display(),
            if state.root_missing {
                "  (folder not found)"
            } else {
                ""
            }
        ));
    }
    out
}

fn sources_json(index: &ProviderHistoryIndex, roots: &HistoryRoots) -> Value {
    let list: Vec<Value> = Provider::ALL
        .into_iter()
        .map(|provider| {
            let state = index.source(provider);
            json!({
                "provider": provider.id(),
                "label": provider.label(),
                "enabled": state.enabled,
                "root": roots.root(provider),
                "root_missing": state.root_missing,
                "files_seen": state.files_seen,
                "truncated": state.truncated,
                "last_scan_ms": state.last_scan_ms,
                "sessions": index.entries.iter().filter(|e| e.provider == provider).count(),
            })
        })
        .collect();
    json!({ "sources": list, "text": sources_text(index, roots) })
}

fn sources(ctx: &Ctx, enable: &[String], disable: &[String]) -> Result<Value, String> {
    let mut changed = Vec::new();
    for (names, on) in [(enable, true), (disable, false)] {
        for name in names {
            let provider = Provider::parse(name)?;
            set_source_enabled(&ctx.state_dir, provider, on)?;
            changed.push((provider, on));
        }
    }
    let index = if changed.iter().any(|(_, on)| *on) {
        rescan_enabled(&ctx.state_dir, &ctx.roots, now_epoch_ms())?.index
    } else {
        load_index(&ctx.state_dir).index
    };
    Ok(sources_json(&index, &ctx.roots))
}

fn scan(ctx: &Ctx) -> Result<Value, String> {
    let report = rescan_enabled(&ctx.state_dir, &ctx.roots, now_epoch_ms())?;
    let mut value = sources_json(&report.index, &ctx.roots);
    if !report.index.any_enabled() {
        value["text"] = json!(
            "No provider history is imported. Enable one with `wells history sources --enable claude`.\n"
        );
    }
    value["warning"] = json!(report.warning);
    value["read"] = json!(report.scans.iter().map(|s| s.files_read).sum::<usize>());
    Ok(value)
}

fn row_json(row: &HistoryRow, registry: &AgentRegistry) -> Value {
    let resume = row
        .original_id
        .as_deref()
        .and_then(|id| resume_argv(registry, &row.agent_kind, id));
    json!({
        "handle": row.handle(),
        "badges": row.badges(),
        "agent": row.agent_kind.to_string(),
        "original_id": row.original_id,
        "title": row.title,
        "cwd": row.cwd,
        "last_activity_ms": row.last_activity_ms,
        "wells": row.wells,
        "imported": row.imported,
        "resume_command": resume.as_ref().map(|argv| resume_shell_line(row.cwd.as_deref(), argv)),
    })
}

fn row_line(row: &HistoryRow) -> String {
    let id = row
        .original_id
        .clone()
        .unwrap_or_else(|| row.key.id.clone());
    format!(
        "{:<20} {:<7} {:<10} {}  {}  {}\n",
        row.badges().join("+"),
        row.agent_kind.to_string(),
        id.chars().take(10).collect::<String>(),
        format_utc_minutes(row.last_activity_ms),
        row.cwd.as_deref().unwrap_or("-"),
        row.title
    )
}

fn merged(
    ctx: &Ctx,
    source: &str,
    provider: Option<&str>,
    folder: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
) -> Result<Value, String> {
    let filter = HistoryFilter {
        source: SourceFilter::parse(source)?,
        provider: provider.map(Provider::parse).transpose()?,
        folder: folder.map_or(FolderFilter::Any, FolderFilter::Under),
        query: query.unwrap_or_default(),
    };
    let records = scan_records(&ctx.state_dir)
        .map_err(|err| format!("cannot read Wells history: {err}"))?
        .records;
    let index = load_index(&ctx.state_dir).index;
    let registry = AgentRegistry::load_default();
    let rows = merge_rows(&records, &index.entries, &registry);
    let shown: Vec<&HistoryRow> = filter_rows(&rows, &filter)
        .into_iter()
        .take(limit.unwrap_or(usize::MAX))
        .collect();
    let text = if shown.is_empty() {
        "No matching history.\n".to_owned()
    } else {
        shown.iter().map(|row| row_line(row)).collect()
    };
    Ok(json!({
        "rows": shown.iter().map(|row| row_json(row, &registry)).collect::<Vec<_>>(),
        "text": text,
    }))
}

fn find_entry<'a>(
    index: &'a ProviderHistoryIndex,
    provider: Provider,
    id: &str,
) -> Result<&'a ImportedSession, String> {
    index.find(provider, id).ok_or_else(|| {
        if index.enabled(provider) {
            format!(
                "no imported {} session {id}; run `wells history scan`",
                provider.label()
            )
        } else {
            format!(
                "{} history is not imported; enable it with `wells history sources --enable {}`",
                provider.label(),
                provider.id()
            )
        }
    })
}

fn show(ctx: &Ctx, provider: &str, id: &str) -> Result<Value, String> {
    let provider = Provider::parse(provider)?;
    let index = load_index(&ctx.state_dir).index;
    let entry = find_entry(&index, provider, id)?;
    let preview = load_preview(entry, PREVIEW_LIMITS);
    let registry = AgentRegistry::load_default();
    let resume = resume_argv(&registry, &provider.agent_kind(), &entry.session_id)
        .map(|argv| resume_shell_line(entry.cwd.as_deref(), &argv));
    let mut text = format!(
        "{} {}\nsource: {}\nfolder: {}\n",
        provider.label(),
        entry.session_id,
        entry.path.display(),
        entry.cwd.as_deref().unwrap_or("(not recorded)")
    );
    for message in &preview.messages {
        text.push_str(&format!("\n[{}] {}\n", message.role, message.text));
    }
    for note in &preview.notes {
        text.push_str(&format!("\nnote: {note}\n"));
    }
    if let Some(line) = &resume {
        text.push_str(&format!("\nresume: {line}\n"));
    }
    Ok(json!({
        "entry": entry,
        "messages": preview.messages.iter().map(|m| json!({"role": m.role, "text": m.text})).collect::<Vec<_>>(),
        "truncated": preview.truncated,
        "missing": preview.missing,
        "notes": preview.notes,
        "resume_command": resume,
        "text": text,
    }))
}

fn forget(ctx: &Ctx) -> Result<Value, String> {
    let removed = forget_index(&ctx.state_dir)?;
    let path: &Path = &ctx.state_dir;
    Ok(json!({
        "forgotten": removed,
        "text": if removed {
            format!("Forgot imported history in {}; every source is off.\n", path.display())
        } else {
            "No imported history to forget.\n".to_owned()
        },
    }))
}
