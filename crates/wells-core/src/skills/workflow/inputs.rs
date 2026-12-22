use std::collections::BTreeMap;

use serde_json::Value;

use super::spec::{SLUG_VAR, WorkflowSpec};

pub type Inputs = BTreeMap<String, String>;

pub const SLUG_MAX: usize = 24;
const SLUG_FALLBACK: &str = "run";

pub fn parse_input_args(args: &[String]) -> Result<Inputs, String> {
    let mut inputs = Inputs::new();
    for raw in args {
        let (key, value) = raw
            .split_once('=')
            .ok_or_else(|| format!("--input {raw:?} must look like NAME=VALUE"))?;
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("--input {raw:?} has an empty name"));
        }
        if inputs.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(format!("input `{key}` is given more than once"));
        }
    }
    Ok(inputs)
}

pub fn resolve_inputs(spec: &WorkflowSpec, provided: &Inputs) -> Result<Inputs, String> {
    if let Some(unknown) = provided.keys().find(|key| spec.input(key).is_none()) {
        let accepted: Vec<&str> = spec.inputs.iter().map(|i| i.name.as_str()).collect();
        return Err(format!(
            "unknown input `{unknown}` (accepted: {})",
            if accepted.is_empty() {
                "none".to_owned()
            } else {
                accepted.join(", ")
            }
        ));
    }
    let mut resolved = Inputs::new();
    for input in &spec.inputs {
        let given = provided
            .get(&input.name)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let value = match (given, &input.default) {
            (Some(value), _) => value,
            (None, Some(default)) => default.clone(),
            (None, None) if input.required => {
                return Err(format!("missing required input `{}`", input.name));
            }
            (None, None) => String::new(),
        };
        if !value.is_empty() {
            input.check_value(&value)?;
        }
        resolved.insert(input.name.clone(), value);
    }
    Ok(resolved)
}

pub fn slugify(raw: &str) -> String {
    let mut slug = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= SLUG_MAX {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        SLUG_FALLBACK.to_owned()
    } else {
        slug.to_owned()
    }
}

pub fn slug_for(spec: &WorkflowSpec, inputs: &Inputs) -> String {
    let source = inputs.get("task").filter(|v| !v.is_empty()).or_else(|| {
        spec.inputs
            .iter()
            .filter(|i| i.required)
            .find_map(|i| inputs.get(&i.name).filter(|v| !v.is_empty()))
    });
    slugify(source.map_or("", String::as_str))
}

pub fn with_slug(spec: &WorkflowSpec, inputs: &Inputs) -> Inputs {
    let mut vars = inputs.clone();
    vars.insert(SLUG_VAR.to_owned(), slug_for(spec, inputs));
    vars
}

pub fn substitute(value: &Value, vars: &Inputs) -> Result<Value, String> {
    Ok(match value {
        Value::String(text) => Value::String(substitute_str(text, vars)?),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substitute(item, vars))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), substitute(v, vars)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

pub fn substitute_str(text: &str, vars: &Inputs) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else {
            break;
        };
        let name = rest[start + 2..start + 2 + len].trim();
        let value = vars
            .get(name)
            .ok_or_else(|| format!("unknown variable `{{{{{name}}}}}` in the team recipe"))?;
        out.push_str(&rest[..start]);
        out.push_str(value);
        rest = &rest[start + 2 + len + 2..];
    }
    out.push_str(rest);
    Ok(out)
}
