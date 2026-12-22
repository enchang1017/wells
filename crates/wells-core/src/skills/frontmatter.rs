use super::{DESCRIPTION_MAX_LEN, validate_name};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frontmatter {
    pub name: String,
    pub description: String,
}

pub fn parse_frontmatter(text: &str, folder: &str) -> Result<Frontmatter, String> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = body
        .strip_prefix("---\n")
        .or_else(|| body.strip_prefix("---\r\n"))
        .ok_or("SKILL.md must start with a `---` frontmatter block")?;
    let lines: Vec<&str> = rest.lines().collect();
    let end = lines
        .iter()
        .position(|line| line.trim_end() == "---")
        .ok_or("SKILL.md frontmatter is missing its closing `---`")?;
    let block = &lines[..end];
    let name = field(block, "name").ok_or("frontmatter is missing `name`")?;
    if name != folder {
        return Err(format!(
            "frontmatter `name: {name}` must match the folder name `{folder}`"
        ));
    }
    validate_name(&name)?;
    let description = field(block, "description").unwrap_or_default();
    check_description(&description)?;
    Ok(Frontmatter { name, description })
}

fn check_description(description: &str) -> Result<(), String> {
    let len = description.chars().count();
    if len == 0 {
        return Err("frontmatter `description` is required".to_owned());
    }
    if len > DESCRIPTION_MAX_LEN {
        return Err(format!(
            "frontmatter `description` is {len} characters; the limit is {DESCRIPTION_MAX_LEN}"
        ));
    }
    Ok(())
}

fn field(block: &[&str], key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    let index = block.iter().position(|line| line.starts_with(&prefix))?;
    let raw = block[index][prefix.len()..].trim();
    if matches!(raw, "" | "|" | ">" | "|-" | ">-") {
        let joiner = if raw.starts_with('|') { "\n" } else { " " };
        let continued: Vec<&str> = block[index + 1..]
            .iter()
            .take_while(|line| line.starts_with(' ') || line.starts_with('\t') || line.is_empty())
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .collect();
        return Some(continued.join(joiner));
    }
    Some(unquote(raw).to_owned())
}

fn unquote(raw: &str) -> &str {
    let quoted = raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')));
    if quoted { &raw[1..raw.len() - 1] } else { raw }
}
