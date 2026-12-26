use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::builtin::{BUILTIN_SKILLS, BuiltinFiles, BuiltinSkill, builtin_file};
use super::frontmatter::parse_frontmatter;
use super::tree::{TreeEntry, tree_sha256, walk_tree};
use super::{Scope, SkillsEnv, validate_custom_name};
use crate::BINARY_VERSION;
use crate::osc_recovery::sha256_hex;

pub const WORKFLOW_FILE: &str = "workflow.json";
const SKILL_FILE: &str = "SKILL.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillKind {
    Skill,
    Workflow,
}

impl SkillKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Workflow => "workflow",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSource {
    pub name: String,
    pub scope: Scope,
    pub kind: SkillKind,
    pub description: String,
    pub origin: PathBuf,
    pub files: Vec<TreeEntry>,
    pub tree_sha256: String,
    pub version: String,
    pub invalid: Option<String>,
}

impl SkillSource {
    pub fn is_valid(&self) -> bool {
        self.invalid.is_none()
    }

    pub fn read_file(&self, rel: &str) -> Result<Vec<u8>, String> {
        if self.scope == Scope::Builtin {
            return builtin_file(&self.name, rel)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| format!("built-in skill {} has no {rel}", self.name));
        }
        let path = super::fsio::contained_path(&self.origin, rel)?;
        fs::read(&path).map_err(|err| format!("cannot read {}: {err}", path.display()))
    }

    pub fn executable_count(&self) -> usize {
        self.files.iter().filter(|f| f.executable).count()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub skills: Vec<SkillSource>,
    pub project_root: Option<PathBuf>,
    pub warnings: Vec<String>,
}

impl Catalog {
    pub fn find(&self, name: &str, scope: Option<Scope>) -> Option<&SkillSource> {
        let matches = |s: &&SkillSource| s.name == name && scope.is_none_or(|sc| s.scope == sc);
        [Scope::Project, Scope::Personal, Scope::Builtin]
            .into_iter()
            .find_map(|order| {
                self.skills
                    .iter()
                    .filter(matches)
                    .find(|s| s.scope == order)
            })
    }

    pub fn shadows_personal(&self, source: &SkillSource) -> bool {
        source.scope == Scope::Project
            && self
                .skills
                .iter()
                .any(|s| s.scope == Scope::Personal && s.name == source.name)
    }
}

pub fn scan_catalog(env: &SkillsEnv, project_root: Option<&Path>) -> Catalog {
    let mut catalog = Catalog {
        project_root: project_root.map(Path::to_path_buf),
        ..Catalog::default()
    };
    catalog
        .skills
        .extend(BUILTIN_SKILLS.iter().map(builtin_source));
    scan_scope(&env.personal_dir, Scope::Personal, &mut catalog);
    if let Some(repo) = project_root {
        scan_scope(&project_skills_dir(repo), Scope::Project, &mut catalog);
    }
    catalog
}

pub fn project_skills_dir(repo: &Path) -> PathBuf {
    repo.join(".wells").join("skills")
}

fn scan_scope(dir: &Path, scope: Scope, catalog: &mut Catalog) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            catalog
                .warnings
                .push(format!("cannot read {}: {err}", dir.display()));
            return;
        }
    };
    let mut names: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    names.sort();
    for (name, path) in names {
        let is_dir_or_link = fs::symlink_metadata(&path)
            .map(|m| m.is_dir() || m.file_type().is_symlink())
            .unwrap_or(false);
        if is_dir_or_link {
            catalog.skills.push(scan_dir_source(&path, &name, scope));
        }
    }
}

pub fn scan_dir_source(dir: &Path, name: &str, scope: Scope) -> SkillSource {
    let mut source = SkillSource {
        name: name.to_owned(),
        scope,
        kind: SkillKind::Skill,
        description: String::new(),
        origin: dir.to_path_buf(),
        files: Vec::new(),
        tree_sha256: String::new(),
        version: BINARY_VERSION.to_owned(),
        invalid: None,
    };
    if let Err(err) = fill_source(&mut source, dir) {
        source.invalid = Some(err);
    }
    source
}

fn fill_source(source: &mut SkillSource, dir: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(dir).map_err(|err| format!("cannot inspect: {err}"))?;
    if meta.file_type().is_symlink() {
        return Err("the skill folder is a symlink; copy the folder instead".to_owned());
    }
    source.files = walk_tree(dir)?;
    source.tree_sha256 = tree_sha256(&source.files);
    if source
        .files
        .iter()
        .any(|f| f.rel == super::catalog::WORKFLOW_FILE)
    {
        source.kind = SkillKind::Workflow;
    }
    validate_custom_name(&source.name)?;
    let skill_md = fs::read(dir.join(SKILL_FILE)).map_err(|_| "SKILL.md is missing".to_owned())?;
    let text = String::from_utf8(skill_md).map_err(|_| "SKILL.md is not UTF-8".to_owned())?;
    source.description = parse_frontmatter(&text, &source.name)?.description;
    Ok(())
}

fn builtin_source(skill: &BuiltinSkill) -> SkillSource {
    embedded_source(skill.name, skill.files, &[])
}

pub(super) fn embedded_source(
    name: &'static str,
    base: BuiltinFiles,
    extra: BuiltinFiles,
) -> SkillSource {
    let files: Vec<TreeEntry> = base
        .iter()
        .chain(extra)
        .map(|(rel, bytes)| TreeEntry {
            rel: (*rel).to_owned(),
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
            executable: false,
        })
        .collect();
    let description = builtin_file(name, SKILL_FILE)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| parse_frontmatter(text, name).ok())
        .map(|fm| fm.description)
        .unwrap_or_default();
    let kind = if files.iter().any(|f| f.rel == WORKFLOW_FILE) {
        SkillKind::Workflow
    } else {
        SkillKind::Skill
    };
    SkillSource {
        name: name.to_owned(),
        scope: Scope::Builtin,
        kind,
        description,
        origin: PathBuf::from(format!("<built-in>/{}", name)),
        tree_sha256: tree_sha256(&files),
        files,
        version: BINARY_VERSION.to_owned(),
        invalid: None,
    }
}
