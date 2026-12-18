//! Scopes the sidebar team tree to the active Space's folder (ADR-0029).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::team_model::{Destination, Member, Surface, Team};

pub(super) fn path_within(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    if folder.is_empty() {
        return true;
    }
    let path = path.trim_end_matches('/');
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub(super) fn teams_in_space<'a>(
    teams: Vec<Team<'a>>,
    folder: Option<&str>,
    mounted: &HashSet<String>,
) -> Vec<Team<'a>> {
    let Some(folder) = folder else {
        return teams;
    };
    teams
        .into_iter()
        .filter_map(|team| scope_team(team, folder, mounted))
        .collect()
}

fn scope_team<'a>(team: Team<'a>, folder: &str, mounted: &HashSet<String>) -> Option<Team<'a>> {
    if team.id.is_some() {
        let in_folder = team.cwd.is_some_and(|cwd| path_within(cwd, folder));
        let shown_here = team
            .members
            .iter()
            .any(|member| is_mounted(member, mounted));
        return (in_folder || shown_here).then_some(team);
    }
    let kept: HashSet<String> = team
        .members
        .iter()
        .filter_map(|member| match &member.destination {
            Destination::Terminal(id)
                if mounted.contains(id)
                    || member.cwd.is_some_and(|cwd| path_within(cwd, folder)) =>
            {
                Some(id.clone())
            }
            _ => None,
        })
        .collect();
    let Team {
        id,
        name,
        cwd,
        members,
        running,
        needs_attention,
    } = team;
    let members: Vec<Member<'a>> = members
        .into_iter()
        .filter(|member| match &member.destination {
            Destination::Terminal(id) => kept.contains(id),
            Destination::Surface(Surface::Activity { owner, .. }) => kept.contains(owner),
            Destination::Surface(_) => false,
        })
        .collect();
    (!members.is_empty()).then_some(Team {
        id,
        name,
        cwd,
        members,
        running,
        needs_attention,
    })
}

fn is_mounted(member: &Member<'_>, mounted: &HashSet<String>) -> bool {
    matches!(&member.destination, Destination::Terminal(id) if mounted.contains(id))
}

pub(super) fn display_folder(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    abbreviate_home(path, &home)
}

fn abbreviate_home(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return path.to_owned();
    }
    match path.strip_prefix(home) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

pub(super) fn folder_name(path: &str) -> String {
    Path::new(path.trim_end_matches('/'))
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_owned())
}

pub(super) fn resolve_space_folder(raw: &str) -> Result<Option<String>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let path = if raw == "~" || raw.starts_with("~/") {
        let home = std::env::var_os("HOME").ok_or("Cannot expand ~ without a home folder.")?;
        PathBuf::from(home).join(raw.strip_prefix("~/").unwrap_or(""))
    } else {
        PathBuf::from(raw)
    };
    let canonical = path
        .canonicalize()
        .map_err(|_| format!("Folder not found: {raw}"))?;
    if !canonical.is_dir() {
        return Err(format!("Not a folder: {raw}"));
    }
    canonical
        .to_str()
        .map(|path| Some(path.to_owned()))
        .ok_or_else(|| "Folder path is not valid UTF-8.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_within_matches_folder_and_children_only() {
        assert!(path_within("/Users/a/wells", "/Users/a/wells"));
        assert!(path_within("/Users/a/wells/crates", "/Users/a/wells/"));
        assert!(!path_within("/Users/a/wells-old", "/Users/a/wells"));
        assert!(!path_within("/Users/a", "/Users/a/wells"));
    }

    #[test]
    fn home_prefix_is_abbreviated_with_tilde() {
        assert_eq!(
            abbreviate_home("/Users/a/Dev/wells", "/Users/a"),
            "~/Dev/wells"
        );
        assert_eq!(abbreviate_home("/Users/a", "/Users/a/"), "~");
        assert_eq!(abbreviate_home("/Users/ab/x", "/Users/a"), "/Users/ab/x");
        assert_eq!(abbreviate_home("/opt/x", ""), "/opt/x");
    }

    #[test]
    fn folder_name_uses_last_component() {
        assert_eq!(folder_name("/Users/a/Dev/wells/"), "wells");
        assert_eq!(folder_name("/"), "/");
    }

    #[test]
    fn resolve_space_folder_canonicalizes_and_rejects_missing() {
        let dir = std::env::temp_dir().canonicalize().unwrap();
        let resolved = resolve_space_folder(&format!("{}/", dir.display())).unwrap();
        assert_eq!(resolved.as_deref(), dir.to_str());
        assert_eq!(resolve_space_folder("  ").unwrap(), None);
        assert!(resolve_space_folder("/definitely/not/here/wells").is_err());
    }
}
