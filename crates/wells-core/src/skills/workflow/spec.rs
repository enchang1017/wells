use std::collections::BTreeSet;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::super::tree::safe_relative;

pub const WORKFLOW_SCHEMA: u32 = 1;
pub const SLUG_VAR: &str = "slug";
const INPUT_NAME_MAX: usize = 32;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeMode {
    #[default]
    None,
    Team,
    Member,
}

impl WorktreeMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Team => "team",
            Self::Member => "member",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    Git,
    Jira,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSpec {
    pub name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl InputSpec {
    pub fn check_value(&self, value: &str) -> Result<(), String> {
        if !self.choices.is_empty() && !self.choices.iter().any(|c| c == value) {
            return Err(format!(
                "input `{}` must be one of {}; got {value:?}",
                self.name,
                self.choices.join(", ")
            ));
        }
        if let Some(pattern) = &self.pattern {
            let re = compile(&self.name, pattern)?;
            if !re.is_match(value) {
                return Err(format!(
                    "input `{}` must match {pattern}; got {value:?}",
                    self.name
                ));
            }
        }
        Ok(())
    }

    pub fn label(&self) -> String {
        if self.required {
            format!("{}*", self.name)
        } else {
            self.name.clone()
        }
    }

    fn validate(&self) -> Result<(), String> {
        validate_input_name(&self.name)?;
        if let Some(pattern) = &self.pattern {
            compile(&self.name, pattern)?;
        }
        let mut seen = BTreeSet::new();
        for choice in &self.choices {
            if choice.trim().is_empty() || !seen.insert(choice) {
                return Err(format!(
                    "input `{}` has an empty or repeated choice",
                    self.name
                ));
            }
        }
        if let Some(default) = &self.default {
            self.check_value(default)
                .map_err(|err| format!("default does not fit: {err}"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowSpec {
    pub schema: u32,
    pub title: String,
    pub recipe: String,
    #[serde(default)]
    pub worktree: WorktreeMode,
    #[serde(default)]
    pub requires: Vec<Requirement>,
    #[serde(default)]
    pub inputs: Vec<InputSpec>,
}

impl WorkflowSpec {
    pub fn input(&self, name: &str) -> Option<&InputSpec> {
        self.inputs.iter().find(|input| input.name == name)
    }

    pub fn requires(&self, requirement: Requirement) -> bool {
        self.requires.contains(&requirement)
    }

    pub fn input_labels(&self) -> String {
        self.inputs
            .iter()
            .map(InputSpec::label)
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema != WORKFLOW_SCHEMA {
            return Err(format!(
                "workflow.json schema {} is not supported (expected {WORKFLOW_SCHEMA})",
                self.schema
            ));
        }
        if self.title.trim().is_empty() {
            return Err("workflow.json `title` must not be empty".to_owned());
        }
        if self.recipe.trim().is_empty() {
            return Err("workflow.json `recipe` must name the team recipe file".to_owned());
        }
        safe_relative(&self.recipe).map_err(|err| format!("workflow.json `recipe`: {err}"))?;
        let mut names = BTreeSet::new();
        for input in &self.inputs {
            if !names.insert(input.name.as_str()) {
                return Err(format!(
                    "workflow.json declares input `{}` twice",
                    input.name
                ));
            }
            input
                .validate()
                .map_err(|err| format!("workflow.json input `{}`: {err}", input.name))?;
        }
        Ok(())
    }
}

pub fn parse_workflow_json(text: &str) -> Result<WorkflowSpec, String> {
    let spec: WorkflowSpec =
        serde_json::from_str(text).map_err(|err| format!("workflow.json is not valid: {err}"))?;
    spec.validate()?;
    Ok(spec)
}

fn validate_input_name(name: &str) -> Result<(), String> {
    let bytes = name.as_bytes();
    let ok = bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        && bytes.len() <= INPUT_NAME_MAX;
    if !ok {
        return Err(format!(
            "`{name}` is not a valid input name: use 1-{INPUT_NAME_MAX} lowercase letters, digits or `_`, starting with a letter"
        ));
    }
    if name == SLUG_VAR {
        return Err(format!(
            "`{SLUG_VAR}` is filled in by Wells and cannot be an input"
        ));
    }
    Ok(())
}

fn compile(name: &str, pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|err| format!("input `{name}` has an invalid pattern: {err}"))
}
