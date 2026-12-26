use wells_protocol::MessageEnvelope;

pub const ENVELOPE_TAG: &str = "wells";
pub const MAX_INLINE_CHARS: usize = 2_000;
pub const MAX_INLINE_LINES: usize = 40;
pub const SUMMARY_CHARS: usize = 120;

const CLOSE_TAG_ESCAPED: &str = "<\\/wells>";

pub fn sender_label(address: Option<&str>, name: Option<&str>, id: &str) -> String {
    let address = address.map(str::trim).filter(|s| !s.is_empty());
    let name = name.map(str::trim).filter(|s| !s.is_empty());
    match (address, name) {
        (Some(addr), Some(name)) => format!("{addr} {name}"),
        (Some(addr), None) => addr.to_owned(),
        (None, Some(name)) => name.to_owned(),
        (None, None) => id.to_owned(),
    }
}

pub fn reply_command(target: &str) -> String {
    format!("wells send {target} \"...\"")
}

pub fn envelope_from_session(
    address: Option<&str>,
    name: Option<&str>,
    id: &str,
) -> MessageEnvelope {
    let reply_target = address
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    MessageEnvelope {
        from: sender_label(address, name, id),
        reply: Some(reply_command(reply_target)),
        ..MessageEnvelope::default()
    }
}

pub fn render_envelope(envelope: &MessageEnvelope, body: &str) -> String {
    let mut open = format!("<{ENVELOPE_TAG}");
    push_attr(&mut open, "from", Some(&envelope.from));
    push_attr(&mut open, "msg", envelope.msg.as_deref());
    push_attr(&mut open, "to", envelope.to.as_deref());
    push_attr(&mut open, "team", envelope.team.as_deref());
    push_attr(&mut open, "event", envelope.event.as_deref());
    push_attr(&mut open, "reply", envelope.reply.as_deref());
    format!("{open}>{}</{ENVELOPE_TAG}>", sanitize_body(body))
}

fn push_attr(out: &mut String, key: &str, value: Option<&str>) {
    let Some(value) = value else {
        return;
    };
    out.push(' ');
    out.push_str(key);
    out.push_str("=\"");
    out.push_str(&escape_attr(value));
    out.push('"');
}

pub fn escape_attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub fn sanitize_body(body: &str) -> String {
    let cleaned: String = body
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect();
    escape_close_tag(cleaned.trim_end())
}

fn escape_close_tag(text: &str) -> String {
    let needle = "</wells>";
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(found) = lower[cursor..].find(needle) {
        let at = cursor + found;
        out.push_str(&text[cursor..at]);
        out.push_str(CLOSE_TAG_ESCAPED);
        cursor = at + needle.len();
    }
    out.push_str(&text[cursor..]);
    out
}

pub fn needs_offload(body: &str) -> bool {
    body.chars().count() > MAX_INLINE_CHARS || body.lines().count() > MAX_INLINE_LINES
}

pub fn offload_summary(body: &str, path: &str) -> String {
    let first = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut head: String = first.chars().take(SUMMARY_CHARS).collect();
    if first.chars().count() > SUMMARY_CHARS {
        head.push('…');
    }
    if head.is_empty() {
        format!("(full message: {path})")
    } else {
        format!("{head} (full message: {path})")
    }
}

#[cfg(test)]
#[path = "message_tests.rs"]
mod tests;
