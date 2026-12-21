use std::path::{Path, PathBuf};

const MAX_SCANNED: usize = 5_000;
const MAX_SUGGESTIONS: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FolderSuggestions {
    pub(super) base: String,
    pub(super) prefix: String,
    pub(super) names: Vec<String>,
}

impl FolderSuggestions {
    pub(super) fn path_of(&self, index: usize) -> Option<String> {
        self.names
            .get(index)
            .map(|name| format!("{}{name}/", self.base))
    }

    pub(super) fn complete(&self, highlighted: Option<usize>) -> Option<String> {
        if let Some(path) = highlighted.and_then(|index| self.path_of(index)) {
            return Some(path);
        }
        if self.names.len() == 1 {
            return self.path_of(0);
        }
        let shared = shared_prefix(&self.names)?;
        (shared.chars().count() > self.prefix.chars().count())
            .then(|| format!("{}{shared}", self.base))
    }
}

pub(super) fn split_input(input: &str) -> Option<(String, String)> {
    if input == "~" {
        return Some(("~/".to_owned(), String::new()));
    }
    let slash = input.rfind('/')?;
    let (base, prefix) = input.split_at(slash + 1);
    (base.starts_with('/') || base.starts_with("~/")).then(|| (base.to_owned(), prefix.to_owned()))
}

fn resolve(base: &str, home: Option<&Path>) -> Option<PathBuf> {
    match base.strip_prefix("~/") {
        Some(rest) => home.map(|home| home.join(rest)),
        None => Some(PathBuf::from(base)),
    }
}

pub(super) fn suggest(input: &str, home: Option<&Path>) -> FolderSuggestions {
    let Some((base, prefix)) = split_input(input) else {
        return FolderSuggestions::default();
    };
    let names = resolve(&base, home)
        .map(|dir| matching_folders(&dir, &prefix))
        .unwrap_or_default();
    FolderSuggestions {
        base,
        prefix,
        names,
    }
}

fn matching_folders(dir: &Path, prefix: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let wanted = prefix.to_lowercase();
    let show_hidden = prefix.starts_with('.');
    let mut names: Vec<String> = entries
        .take(MAX_SCANNED)
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let visible = show_hidden || !name.starts_with('.');
            let matches = name.to_lowercase().starts_with(&wanted);
            (visible && matches && entry.path().is_dir()).then_some(name)
        })
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.truncate(MAX_SUGGESTIONS);
    names
}

fn shared_prefix(names: &[String]) -> Option<String> {
    let (first, rest) = names.split_first()?;
    let mut shared = first.clone();
    for name in rest {
        let length = first
            .chars()
            .zip(name.chars())
            .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            .count();
        let current = shared.chars().count().min(length);
        shared = first.chars().take(current).collect();
    }
    Some(shared)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use wells_test_harness::TestSandbox;

    use super::*;

    fn tree() -> TestSandbox {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().join("tree");
        for dir in ["Projects", "Pictures", "public", ".config", "Titan/Aqive"] {
            fs::create_dir_all(root.join(dir)).expect("dir");
        }
        fs::write(root.join("Procfile"), "").expect("file");
        sandbox
    }

    fn input(sandbox: &TestSandbox, rest: &str) -> String {
        format!("{}/tree/{rest}", sandbox.root_dir().display())
    }

    #[test]
    fn split_input_needs_an_absolute_or_home_path() {
        assert_eq!(
            split_input("/Users/me/pro"),
            Some(("/Users/me/".into(), "pro".into()))
        );
        assert_eq!(split_input("/"), Some(("/".into(), String::new())));
        assert_eq!(split_input("~"), Some(("~/".into(), String::new())));
        assert_eq!(split_input("~/Dev/w"), Some(("~/Dev/".into(), "w".into())));
        assert_eq!(split_input("relative/path"), None);
        assert_eq!(split_input("wells"), None);
        assert_eq!(split_input(""), None);
    }

    #[test]
    fn lists_only_visible_child_folders_sorted_without_case() {
        let sandbox = tree();
        let found = suggest(&input(&sandbox, ""), None);
        assert_eq!(found.names, ["Pictures", "Projects", "public", "Titan"]);
        assert_eq!(found.prefix, "");
    }

    #[test]
    fn filters_by_prefix_ignoring_case_and_shows_hidden_on_a_dot() {
        let sandbox = tree();
        assert_eq!(
            suggest(&input(&sandbox, "p"), None).names,
            ["Pictures", "Projects", "public"]
        );
        assert_eq!(suggest(&input(&sandbox, "PRO"), None).names, ["Projects"]);
        assert_eq!(suggest(&input(&sandbox, ".c"), None).names, [".config"]);
        assert!(suggest(&input(&sandbox, "zzz"), None).names.is_empty());
        assert!(suggest(&input(&sandbox, "missing/"), None).names.is_empty());
    }

    #[test]
    fn home_paths_expand_against_the_given_home() {
        let sandbox = tree();
        let found = suggest("~/Ti", Some(&sandbox.root_dir().join("tree")));
        assert_eq!(found.names, ["Titan"]);
        assert_eq!(found.complete(None).as_deref(), Some("~/Titan/"));
        assert!(suggest("~/Ti", None).names.is_empty());
    }

    #[test]
    fn tab_completes_a_single_match_into_the_folder() {
        let sandbox = tree();
        let found = suggest(&input(&sandbox, "ti"), None);
        assert_eq!(found.complete(None), Some(input(&sandbox, "Titan/")));
    }

    #[test]
    fn tab_extends_to_the_shared_prefix_then_stops() {
        let sandbox = tree();
        let found = suggest(&input(&sandbox, "p"), None);
        assert_eq!(
            found.complete(None),
            None,
            "Pictures/Projects/public share only `p`"
        );
        let found = suggest(&input(&sandbox, "Pr"), None);
        assert_eq!(found.complete(None), Some(input(&sandbox, "Projects/")));
        let names = vec!["wells-app".to_owned(), "wells-core".to_owned()];
        let shared = FolderSuggestions {
            base: "/x/".into(),
            prefix: "w".into(),
            names,
        };
        assert_eq!(shared.complete(None).as_deref(), Some("/x/wells-"));
    }

    #[test]
    fn a_highlighted_row_wins_over_the_shared_prefix() {
        let sandbox = tree();
        let found = suggest(&input(&sandbox, "p"), None);
        assert_eq!(found.complete(Some(2)), Some(input(&sandbox, "public/")));
        assert_eq!(found.complete(Some(9)), None);
    }
}
