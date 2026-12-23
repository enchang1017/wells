use wells_core::dir_listing::DirListing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRequest {
    pub generation: u64,
    pub dir: String,
}

#[derive(Clone, Debug, Default)]
pub struct FolderBrowser {
    home: Option<String>,
    loaded_dir: Option<String>,
    listing: Option<Result<DirListing, String>>,
    requested: Option<String>,
    generation: u64,
    cache: Vec<DirListing>,
    pub highlight: Option<usize>,
}

const CACHE_LIMIT: usize = 32;

pub fn split_input(input: &str) -> Option<(String, String)> {
    if input.is_empty() {
        return Some((String::new(), String::new()));
    }
    if input == "~" {
        return Some(("~/".to_owned(), String::new()));
    }
    let slash = input.rfind('/')?;
    let (base, prefix) = input.split_at(slash + 1);
    (base.starts_with('/') || base.starts_with("~/")).then(|| (base.to_owned(), prefix.to_owned()))
}

fn trim_dir(dir: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn join_home(home: &str, rest: &str) -> String {
    let home = home.trim_end_matches('/');
    match rest.trim_end_matches('/') {
        "" => trim_dir(home),
        rest => format!("{home}/{rest}"),
    }
}

fn matches_prefix(name: &str, prefix: &str) -> bool {
    let visible = prefix.starts_with('.') || !name.starts_with('.');
    visible && name.to_lowercase().starts_with(&prefix.to_lowercase())
}

fn shared_prefix(names: &[&str]) -> Option<String> {
    let (first, rest) = names.split_first()?;
    let mut length = first.chars().count();
    for name in rest {
        let common = first
            .chars()
            .zip(name.chars())
            .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            .count();
        length = length.min(common);
    }
    Some(first.chars().take(length).collect())
}

impl FolderBrowser {
    pub fn with_home(home: Option<String>) -> Self {
        Self {
            home: home.map(|home| trim_dir(&home)),
            ..Self::default()
        }
    }

    pub fn reset(&mut self, home: Option<String>) {
        let generation = self.generation + 1;
        *self = Self::with_home(home);
        self.generation = generation;
    }

    pub fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    pub fn wanted_dir(&self, input: &str) -> Option<String> {
        let (base, _) = split_input(input)?;
        if base.is_empty() {
            return Some(self.home.clone().unwrap_or_default());
        }
        match base.strip_prefix("~/") {
            Some(rest) => Some(
                self.home
                    .as_deref()
                    .map_or_else(String::new, |home| join_home(home, rest)),
            ),
            None => Some(trim_dir(&base)),
        }
    }

    pub fn needs_request(&self, input: &str) -> Option<String> {
        let wanted = self.wanted_dir(input)?;
        let loaded = self.loaded_dir.as_deref() == Some(wanted.as_str());
        let pending = self.requested.as_deref() == Some(wanted.as_str());
        (!loaded && !pending).then_some(wanted)
    }

    pub fn begin(&mut self, dir: String) -> ListRequest {
        self.generation += 1;
        self.requested = Some(dir.clone());
        self.highlight = None;
        ListRequest {
            generation: self.generation,
            dir,
        }
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }

    pub fn apply(&mut self, request: &ListRequest, result: Result<DirListing, String>) -> bool {
        if !self.is_current(request.generation) {
            return false;
        }
        self.requested = None;
        self.highlight = None;
        let key = match &result {
            Ok(listing) if request.dir.is_empty() => {
                self.home = Some(trim_dir(&listing.dir));
                trim_dir(&listing.dir)
            }
            _ => request.dir.clone(),
        };
        if let Ok(listing) = &result {
            self.remember(&key, listing);
        }
        self.loaded_dir = Some(key);
        self.listing = Some(result);
        true
    }

    fn remember(&mut self, key: &str, listing: &DirListing) {
        self.cache.retain(|cached| cached.dir != key);
        let mut entry = listing.clone();
        entry.dir = key.to_owned();
        self.cache.push(entry);
        if self.cache.len() > CACHE_LIMIT {
            self.cache.remove(0);
        }
    }

    pub fn restore_cached(&mut self, input: &str) -> bool {
        let Some(wanted) = self.needs_request(input) else {
            return false;
        };
        let Some(cached) = self.cache.iter().find(|c| c.dir == wanted).cloned() else {
            return false;
        };
        self.generation += 1;
        self.requested = None;
        self.highlight = None;
        self.loaded_dir = Some(wanted);
        self.listing = Some(Ok(cached));
        true
    }

    fn current(&self, input: &str) -> Option<&Result<DirListing, String>> {
        let wanted = self.wanted_dir(input)?;
        (self.loaded_dir.as_deref() == Some(wanted.as_str()))
            .then_some(self.listing.as_ref())
            .flatten()
    }

    pub fn is_loading(&self, input: &str) -> bool {
        self.requested.is_some() && self.current(input).is_none()
    }

    pub fn error(&self, input: &str) -> Option<&str> {
        self.current(input)?.as_ref().err().map(String::as_str)
    }

    pub fn truncated(&self, input: &str) -> bool {
        matches!(self.current(input), Some(Ok(listing)) if listing.truncated)
    }

    pub fn visible(&self, input: &str) -> Vec<&str> {
        let Some(Ok(listing)) = self.current(input) else {
            return Vec::new();
        };
        let prefix = split_input(input)
            .map(|(_, prefix)| prefix)
            .unwrap_or_default();
        listing
            .entries
            .iter()
            .map(String::as_str)
            .filter(|name| matches_prefix(name, &prefix))
            .collect()
    }

    pub fn move_highlight(&mut self, input: &str, down: bool) {
        let count = self.visible(input).len();
        if count == 0 {
            self.highlight = None;
            return;
        }
        self.highlight = Some(match (self.highlight, down) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(i), true) => (i + 1) % count,
            (Some(i), false) => (i + count - 1) % count,
        });
    }

    fn base_text(input: &str) -> String {
        match split_input(input) {
            Some((base, _)) if base.is_empty() => "~/".to_owned(),
            Some((base, _)) => base,
            None => String::new(),
        }
    }

    pub fn path_of(&self, input: &str, index: usize) -> Option<String> {
        let name = *self.visible(input).get(index)?;
        Some(format!("{}{name}/", Self::base_text(input)))
    }

    pub fn enter_target(&self, input: &str) -> Option<String> {
        self.path_of(input, self.highlight?)
    }

    pub fn complete(&self, input: &str) -> Option<String> {
        if let Some(path) = self.enter_target(input) {
            return Some(path);
        }
        let visible = self.visible(input);
        if visible.len() == 1 {
            return self.path_of(input, 0);
        }
        let prefix = split_input(input)?.1;
        let shared = shared_prefix(&visible)?;
        (shared.chars().count() > prefix.chars().count())
            .then(|| format!("{}{shared}", Self::base_text(input)))
    }

    pub fn go_up(&self, input: &str) -> Option<String> {
        if !input.ends_with('/') || input == "/" {
            return None;
        }
        if input == "~/" {
            let home = self.home.as_deref()?;
            return parent_of(home);
        }
        let trimmed = input.trim_end_matches('/');
        let slash = trimmed.rfind('/')?;
        Some(trimmed[..=slash].to_owned())
    }

    pub fn resolved_folder(&self, input: &str) -> String {
        let raw = input.trim();
        let expanded = match (raw.strip_prefix("~/"), raw == "~", self.home.as_deref()) {
            (Some(rest), _, Some(home)) => join_home(home, rest),
            (None, true, Some(home)) => home.to_owned(),
            _ => raw.to_owned(),
        };
        if expanded.len() > 1 {
            expanded.trim_end_matches('/').to_owned()
        } else {
            expanded
        }
    }
}

fn parent_of(dir: &str) -> Option<String> {
    let trimmed = dir.trim_end_matches('/');
    let slash = trimmed.rfind('/')?;
    Some(trimmed[..=slash].to_owned())
}

pub fn last_segment(folder: &str) -> Option<String> {
    let trimmed = folder.trim().trim_end_matches('/');
    let name = trimmed.rsplit('/').next()?;
    (!name.is_empty() && name != "~").then(|| name.to_owned())
}

#[cfg(test)]
#[path = "folder_browser_tests.rs"]
mod tests;
