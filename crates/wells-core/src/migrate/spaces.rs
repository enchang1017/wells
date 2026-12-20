use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::layout_port::LayoutView;
use super::paths::{MigrateEnv, read_optional};
use super::plan::{Change, Group, ItemStatus, PlanItem};

const TAG_SHIFT: u32 = 32;
const MAX_TAG: u64 = 0x000F_FFFF;
const MAX_SEARCH_DEPTH: usize = 4;
const SHARED_SCHEMA_VERSION: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrSpace {
    pub name: String,
    pub named: bool,
    pub folder: Option<String>,
    pub machine: Option<String>,
    pub terminals: usize,
}

pub fn parse_herdr_spaces(raw: &str) -> Result<Vec<HerdrSpace>, String> {
    let root: Value = serde_json::from_str(raw)
        .map_err(|err| format!("not JSON ({err}); save it with `herdr-app ls > file.json`"))?;
    let array = find_spaces(&root, 0).ok_or_else(|| {
        "no `spaces` list found; expected the output of `herdr-app ls`".to_owned()
    })?;
    Ok(array
        .iter()
        .filter_map(Value::as_object)
        .map(space_from)
        .collect())
}

fn find_spaces(value: &Value, depth: usize) -> Option<&Vec<Value>> {
    match value {
        Value::Array(items) if looks_like_spaces(items) => Some(items),
        Value::Object(map) => {
            if let Some(Value::Array(items)) = map.get("spaces") {
                return Some(items);
            }
            if depth >= MAX_SEARCH_DEPTH {
                return None;
            }
            map.values().find_map(|child| find_spaces(child, depth + 1))
        }
        _ => None,
    }
}

fn looks_like_spaces(items: &[Value]) -> bool {
    !items.is_empty()
        && items.iter().all(|item| {
            item.as_object()
                .is_some_and(|obj| obj.contains_key("folder"))
        })
}

fn space_from(obj: &Map<String, Value>) -> HerdrSpace {
    let text = |key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let name = text("name").unwrap_or_default();
    let named = obj
        .get("named")
        .and_then(Value::as_bool)
        .unwrap_or(!name.is_empty());
    HerdrSpace {
        name,
        named,
        folder: obj.get("folder").and_then(Value::as_str).map(str::to_owned),
        machine: text("machine"),
        terminals: count_terminals(obj),
    }
}

fn count_terminals(space: &Map<String, Value>) -> usize {
    let Some(Value::Array(tabs)) = space.get("tabs") else {
        return 0;
    };
    tabs.iter()
        .filter_map(Value::as_object)
        .map(|tab| match (tab.get("terminals"), tab.get("panes")) {
            (Some(Value::Array(terms)), _) => terms.len(),
            (_, Some(Value::Array(panes))) => panes.len(),
            (_, Some(panes)) => panes.as_u64().unwrap_or(0) as usize,
            _ => 0,
        })
        .sum()
}

pub(super) fn plan(env: &MigrateEnv, layout: &LayoutView, seed: u64) -> Vec<PlanItem> {
    let Some(file) = env.herdr.spaces_file.as_deref() else {
        return vec![PlanItem::new(Group::Spaces, "spaces", "herdr-app").status(
            ItemStatus::Unsupported,
            "Herdr keeps Spaces in its core, not in a file: save them with `herdr-app ls > herdr-spaces.json` and pass --spaces-from herdr-spaces.json",
        )];
    };
    let source = file.display().to_string();
    let parsed = read_optional(file)
        .and_then(|raw| raw.ok_or_else(|| format!("{source} does not exist")))
        .and_then(|raw| parse_herdr_spaces(&raw));
    match parsed {
        Ok(spaces) => plan_spaces(env, &spaces, layout, &source, seed),
        Err(err) => vec![
            PlanItem::new(Group::Spaces, "spaces", source).status(ItemStatus::Unsupported, err),
        ],
    }
}

pub(super) fn plan_spaces(
    env: &MigrateEnv,
    spaces: &[HerdrSpace],
    layout: &LayoutView,
    source: &str,
    seed: u64,
) -> Vec<PlanItem> {
    let blocked = layout_block_reason(layout);
    let document = match layout {
        LayoutView::Ready { document, .. } => Some(document),
        _ => None,
    };
    let mut folders = document.map(existing_local_folders).unwrap_or_default();
    let mut ids = IdAllocator::new(document, seed);
    spaces
        .iter()
        .enumerate()
        .map(|(index, space)| {
            let key = space_key(index, space);
            let base = PlanItem::new(Group::Spaces, key, source);
            plan_one(env, space, base, blocked.as_deref(), &mut folders, &mut ids)
        })
        .collect()
}

fn space_key(index: usize, space: &HerdrSpace) -> String {
    if space.name.is_empty() {
        format!("space {}", index + 1)
    } else {
        space.name.clone()
    }
}

fn plan_one(
    env: &MigrateEnv,
    space: &HerdrSpace,
    base: PlanItem,
    blocked: Option<&str>,
    folders: &mut BTreeSet<String>,
    ids: &mut IdAllocator,
) -> PlanItem {
    if let Some(machine) = &space.machine {
        return base.status(
            ItemStatus::Unsupported,
            format!("lives on machine `{machine}`; add it with `wells machine` and create the Space there"),
        );
    }
    let Some(raw_folder) = space.folder.as_deref() else {
        return base.status(ItemStatus::Unsupported, "no folder in the Herdr listing");
    };
    let folder = normalize_folder(&env.expand_folder(raw_folder));
    let base = base.target(format!("Wells Space at {folder}"));
    let left_behind = terminals_note(space.terminals);
    if let Some(reason) = blocked {
        return base.status(ItemStatus::Unsupported, reason.to_owned());
    }
    if !folders.insert(folder.clone()) {
        return base.status(
            ItemStatus::AlreadyPresent,
            format!("a Wells Space for this folder already exists{left_behind}"),
        );
    }
    let name = if space.named {
        space.name.clone()
    } else {
        String::new()
    };
    let document = ids.space(&name, &folder);
    base.status(
        ItemStatus::Import,
        format!("new Space with one empty pane{left_behind}"),
    )
    .change(Change::Space(document))
}

fn terminals_note(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => "; its 1 terminal stays running in Herdr".to_owned(),
        n => format!("; its {n} terminals stay running in Herdr"),
    }
}

fn layout_block_reason(layout: &LayoutView) -> Option<String> {
    match layout {
        LayoutView::Unavailable(reason) => Some(format!(
            "{reason}; start it (`wells server start`) to check and import Spaces"
        )),
        LayoutView::Empty => Some(
            "Wells has no shared layout yet: open Wells.app once, then run the import again"
                .to_owned(),
        ),
        LayoutView::Ready { document, .. } => match document.get("schema_version").and_then(Value::as_u64) {
            Some(version) if version > SHARED_SCHEMA_VERSION => Some(format!(
                "the shared layout uses schema {version}; update Wells first"
            )),
            _ if !document.get("spaces").is_some_and(Value::is_array) => Some(
                "the shared layout uses an older format: open Wells.app once, then run the import again"
                    .to_owned(),
            ),
            _ => None,
        },
    }
}

pub(super) fn normalize_folder(folder: &str) -> String {
    let trimmed = folder.trim();
    if trimmed.len() > 1 {
        trimmed.trim_end_matches('/').to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn existing_local_folders(document: &Value) -> BTreeSet<String> {
    document
        .get("spaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|space| {
            space
                .get("machine")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        })
        .filter_map(|space| space.get("default_cwd").and_then(Value::as_str))
        .map(normalize_folder)
        .collect()
}

pub(super) struct IdAllocator {
    tag: u64,
    counter: u64,
}

impl IdAllocator {
    pub(super) fn new(document: Option<&Value>, seed: u64) -> Self {
        let used = document.map(used_tags).unwrap_or_default();
        let mut tag = seed % MAX_TAG + 1;
        while used.contains(&tag) {
            tag = tag % MAX_TAG + 1;
        }
        Self { tag, counter: 0 }
    }

    fn next(&mut self) -> u64 {
        self.counter += 1;
        (self.tag << TAG_SHIFT) | self.counter
    }

    fn space(&mut self, name: &str, folder: &str) -> Value {
        let space_id = format!("space-{}", self.next());
        let tab_id = self.next();
        let pane_id = self.next();
        json!({
            "id": space_id,
            "name": name,
            "default_cwd": folder,
            "tabs": [{ "id": tab_id, "root": { "kind": "leaf", "pane_id": pane_id } }],
        })
    }
}

fn used_tags(document: &Value) -> BTreeSet<u64> {
    let mut tags = BTreeSet::new();
    collect_tags(document, &mut tags);
    tags
}

fn collect_tags(value: &Value, tags: &mut BTreeSet<u64>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                match (key.as_str(), child) {
                    ("id" | "pane_id", Value::Number(n)) => {
                        tags.extend(n.as_u64().map(|id| id >> TAG_SHIFT));
                    }
                    ("id", Value::String(s)) => {
                        tags.extend(
                            s.strip_prefix("space-")
                                .and_then(|n| n.parse::<u64>().ok())
                                .map(|id| id >> TAG_SHIFT),
                        );
                    }
                    _ => collect_tags(child, tags),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_tags(item, tags)),
        _ => {}
    }
}

pub(super) fn space_has_sessions(space: &Value) -> bool {
    match space {
        Value::Object(map) => map.iter().any(|(key, child)| {
            (key == "session_id" && child.as_str().is_some_and(|s| !s.is_empty()))
                || space_has_sessions(child)
        }),
        Value::Array(items) => items.iter().any(space_has_sessions),
        _ => false,
    }
}

pub(super) fn space_folder(space: &Value) -> Option<String> {
    space
        .get("default_cwd")
        .and_then(Value::as_str)
        .map(normalize_folder)
}
