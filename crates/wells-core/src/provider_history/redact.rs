//! Pattern-based masking of obvious secrets before transcript text is shown or indexed.

use std::sync::OnceLock;

use regex::Regex;

pub const REDACTED: &str = "[REDACTED]";

struct Rules {
    private_key: Regex,
    tokens: Vec<Regex>,
    bearer: Regex,
    assignment: Regex,
}

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| {
        let compile = |pattern: &str| Regex::new(pattern).expect("built-in redaction pattern");
        Rules {
            private_key: compile(
                r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)",
            ),
            tokens: [
                r"\bsk-[A-Za-z0-9_\-]{16,}",
                r"\bgh[pousr]_[A-Za-z0-9]{20,}",
                r"\bgithub_pat_[A-Za-z0-9_]{20,}",
                r"\bAKIA[0-9A-Z]{16}\b",
                r"\bxox[abposr]-[A-Za-z0-9\-]{10,}",
                r"\bAIza[0-9A-Za-z_\-]{30,}",
                r"\beyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}",
            ]
            .into_iter()
            .map(compile)
            .collect(),
            bearer: compile(r"(?i)\b(bearer)\s+[A-Za-z0-9._~+/=\-]{12,}"),
            assignment: compile(
                r#"(?i)\b([A-Za-z0-9_\-]*(?:password|passwd|pwd|secret|token|api[_\-]?key|access[_\-]?key)[A-Za-z0-9_\-]*)(["']?\s*[:=]\s*)("[^"\n]*"|'[^'\n]*'|[^\s,;&"']+)"#,
            ),
        }
    })
}

#[must_use]
pub fn redact_secrets(text: &str) -> String {
    let rules = rules();
    let mut out = rules
        .private_key
        .replace_all(text, "[REDACTED PRIVATE KEY]")
        .into_owned();
    for token in &rules.tokens {
        out = token.replace_all(&out, REDACTED).into_owned();
    }
    out = rules
        .bearer
        .replace_all(&out, format!("$1 {REDACTED}"))
        .into_owned();
    rules
        .assignment
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            if caps[3].contains(REDACTED) {
                return caps[0].to_owned();
            }
            format!("{}{}{REDACTED}", &caps[1], &caps[2])
        })
        .into_owned()
}
