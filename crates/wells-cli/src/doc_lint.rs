use clap::Parser;
use clap::error::ErrorKind;

use crate::Cli;
use wells_core::skills::WELLS_SKILL_FILES;
use wells_core::skills::builtin::{BUILTIN_SKILLS, HERMES_EXTRA_FILES};

const HERDR_MIGRATION_MD: &str = include_str!("../../../docs/herdr-migration.md");

const STATUSES: [&str; 3] = ["supported", "partial", "unsupported"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    CodeBlock,
    InlineSpan,
}

fn split_words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => current.extend(chars.next()),
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(ch);
                in_word = true;
            }
            (None, '\\') => {
                current.extend(chars.next());
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            (None, c) => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if let Some(q) = quote {
        return Err(format!("unterminated {q} quote in: {line}"));
    }
    if in_word {
        words.push(current);
    }
    Ok(words)
}

fn split_commands(line: &str) -> Vec<String> {
    let mut segments = vec![String::new()];
    let mut quote: Option<char> = None;
    let mut prev_space = true;
    for ch in line.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(ch),
            (None, '#') if prev_space => break,
            (None, ';' | '|' | '&') => {
                segments.push(String::new());
                prev_space = true;
                continue;
            }
            _ => {}
        }
        prev_space = ch.is_whitespace();
        if let Some(last) = segments.last_mut() {
            last.push(ch);
        }
    }
    segments
        .into_iter()
        .map(|segment| segment.trim().to_owned())
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn code_block_lines(markdown: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut in_block = false;
    let mut pending = String::new();
    for raw in markdown.lines() {
        if raw.trim_start().starts_with("```") {
            in_block = !in_block;
            continue;
        }
        if !in_block {
            continue;
        }
        let trimmed = raw.trim_end();
        match trimmed.strip_suffix('\\') {
            Some(head) => {
                pending.push_str(head);
                pending.push(' ');
            }
            None => {
                pending.push_str(trimmed);
                lines.push(std::mem::take(&mut pending));
            }
        }
    }
    lines
}

fn inline_code_spans(markdown: &str) -> Vec<String> {
    let mut spans = Vec::new();
    let mut in_block = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            in_block = !in_block;
            continue;
        }
        if in_block {
            continue;
        }
        let parts: Vec<&str> = line.split('`').collect();
        spans.extend(
            parts
                .iter()
                .skip(1)
                .step_by(2)
                .map(|span| span.replace("\\|", "|")),
        );
    }
    spans
}

fn wells_invocations(markdown: &str) -> Vec<(Source, String)> {
    let blocks = code_block_lines(markdown)
        .into_iter()
        .map(|line| (Source::CodeBlock, line));
    let spans = inline_code_spans(markdown)
        .into_iter()
        .map(|span| (Source::InlineSpan, span));
    blocks
        .chain(spans)
        .flat_map(|(source, line)| {
            split_commands(&line)
                .into_iter()
                .map(move |segment| (source, segment))
        })
        .filter(|(_, segment)| segment.starts_with("wells "))
        .collect()
}

fn normalize_placeholders(words: Vec<String>) -> Vec<String> {
    words
        .into_iter()
        .map(|word| word.replace(['[', ']'], ""))
        .filter(|word| !word.is_empty())
        .map(|word| {
            if word == "..." || (word.starts_with('<') && word.ends_with('>')) {
                "1".to_owned()
            } else {
                word
            }
        })
        .collect()
}

fn is_partial_reference(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::MissingRequiredArgument
            | ErrorKind::MissingSubcommand
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    )
}

fn lint_invocation(source: Source, invocation: &str) -> Result<(), String> {
    let words = normalize_placeholders(split_words(invocation)?);
    match Cli::try_parse_from(&words) {
        Ok(_) => Ok(()),
        Err(err) if source == Source::InlineSpan && is_partial_reference(err.kind()) => Ok(()),
        Err(err) => Err(format!("`{invocation}` does not parse: {}", err.kind())),
    }
}

fn lint_markdown(markdown: &str) -> Vec<String> {
    wells_invocations(markdown)
        .iter()
        .filter_map(|(source, invocation)| lint_invocation(*source, invocation).err())
        .collect()
}

fn table_status_counts(markdown: &str) -> [usize; 3] {
    let mut counts = [0; 3];
    for line in markdown.lines().filter(|line| line.starts_with("| ")) {
        let escaped = line.replace("\\|", "/");
        let cells: Vec<&str> = escaped.split('|').collect();
        if let Some(status) = cells.get(3).map(|cell| cell.trim())
            && let Some(index) = STATUSES.iter().position(|s| *s == status)
        {
            counts[index] += 1;
        }
    }
    counts
}

fn summary_counts(markdown: &str) -> [Option<usize>; 3] {
    STATUSES.map(|status| {
        markdown.lines().find_map(|line| {
            line.strip_prefix(&format!("| {status} | "))
                .and_then(|rest| rest.trim_end_matches(" |").trim().parse().ok())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_words_handles_quotes_escapes_and_unterminated_input() {
        assert_eq!(
            split_words(r#"wells send t1 "a \"b\" c" 'd e' f\ g"#).expect("split"),
            vec!["wells", "send", "t1", "a \"b\" c", "d e", "f g"]
        );
        assert!(split_words("wells send t1 \"open").is_err());
    }

    #[test]
    fn split_commands_breaks_on_separators_and_drops_comments() {
        assert_eq!(
            split_commands("wells kill a; wells rm a && echo 'x;y' | cat # wells bogus"),
            vec!["wells kill a", "wells rm a", "echo 'x;y'", "cat"]
        );
    }

    #[test]
    fn invocations_join_continuations_and_read_inline_spans() {
        let md = "```bash\nwells team spawn demo \\\n  --agent shell\n```\nUse `wells ls --running` or `hc ls`.\n";
        assert_eq!(
            wells_invocations(md),
            vec![
                (
                    Source::CodeBlock,
                    "wells team spawn demo    --agent shell".to_owned()
                ),
                (Source::InlineSpan, "wells ls --running".to_owned()),
            ]
        );
    }

    #[test]
    fn lint_rejects_unknown_subcommands_flags_and_bad_quotes() {
        let failures = lint_markdown(
            "`wells bogus`\n`wells ls --nope`\n`wells read \"t1`\n`wells wait t1 --timeout soon`\n",
        );
        assert_eq!(failures.len(), 4, "{failures:?}");
        let block = Source::CodeBlock;
        assert!(lint_invocation(block, "wells read <t> -n <N> [--raw]").is_ok());
        assert!(lint_invocation(block, "wells wait <t> [--state exited] [--timeout 5]").is_ok());
        assert!(lint_invocation(block, "wells desktop ...").is_err());
        assert!(lint_invocation(block, "wells rm").is_err());
        assert!(lint_invocation(Source::InlineSpan, "wells rm").is_ok());
        assert!(lint_invocation(Source::InlineSpan, "wells team").is_ok());
    }

    #[test]
    fn embedded_skill_commands_parse_with_the_real_cli() {
        let mut linted = 0;
        for skill in BUILTIN_SKILLS {
            for (rel, bytes) in skill.files.iter().filter(|(rel, _)| rel.ends_with(".md")) {
                let text = std::str::from_utf8(bytes).expect("built-in skill files are UTF-8");
                let failures = lint_markdown(text);
                assert!(
                    failures.is_empty(),
                    "{}/{rel} drift:\n{}",
                    skill.name,
                    failures.join("\n")
                );
                linted += 1;
            }
        }
        for (rel, bytes) in HERMES_EXTRA_FILES {
            let text = std::str::from_utf8(bytes).expect("Hermes files are UTF-8");
            let failures = lint_markdown(text);
            assert!(failures.is_empty(), "{rel} drift:\n{}", failures.join("\n"));
            assert!(!wells_invocations(text).is_empty(), "{rel} has no commands");
        }
        assert!(linted >= WELLS_SKILL_FILES.len());
        let total: usize = WELLS_SKILL_FILES
            .iter()
            .map(|(_, text)| wells_invocations(text).len())
            .sum();
        assert!(total > 60, "only {total} wells commands across the skill");
    }

    #[test]
    fn herdr_migration_commands_parse_with_the_real_cli() {
        let failures = lint_markdown(HERDR_MIGRATION_MD);
        assert!(
            failures.is_empty(),
            "herdr-migration.md drift:\n{}",
            failures.join("\n")
        );
        assert!(wells_invocations(HERDR_MIGRATION_MD).len() > 50);
    }

    #[test]
    fn herdr_migration_summary_matches_table_rows() {
        let counts = table_status_counts(HERDR_MIGRATION_MD);
        assert_eq!(summary_counts(HERDR_MIGRATION_MD), counts.map(Some));
        assert!(counts.iter().all(|count| *count > 0));
    }

    fn in_any_file(needle: &str) -> bool {
        WELLS_SKILL_FILES
            .iter()
            .any(|(_, text)| text.contains(needle))
    }

    #[test]
    fn embedded_skill_covers_f42_workflow_sections() {
        for heading in [
            "## Acting as a Cross-Agent Team Lead",
            "## Non-Polling Blocking Waits, Screen Reading & Input",
            "## Human Escalation (`Needs You`)",
            "## Session Hash Hygiene & Fast Revival",
            "## Sub-Agents: Spawn, Supervise, Collect",
            "## Layout: Spaces, Tabs, Splits and the Desktop App",
            "## Notifications & Attention",
            "## Cleanup",
            "## Structured API Reference",
            "## Discovery & Setup",
            "## Operating rules",
            "## If you are a worker",
        ] {
            assert!(in_any_file(heading), "missing {heading}");
        }
        for needle in [
            "wells supervise --parent",
            "wells parent-notify --off",
            "wells deliver",
            "wells template run",
            "wells desktop run",
            "wells desktop state",
            "wells kill --all",
            "wells rm --force",
            "layout.watch",
            "desktop.run_action",
            "WELLS_PARENT_SESSION_ID",
            "wells workflow run",
            "wells history merged",
            "wells session bind-hash",
            "wells jira login",
        ] {
            assert!(in_any_file(needle), "missing {needle}");
        }
    }
}
