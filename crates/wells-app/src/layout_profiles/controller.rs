use std::path::PathBuf;

use super::builtin::{self, builtin_profiles, default_profile};
use super::model::{DockSlot, LayoutProfile, MAX_PROFILE_NAME_CHARS, validate_profile_name};
use super::panels::{PanelRegistry, PanelSpec};
use super::store::{DirScan, ProfileStore, ScanDelta, scan_dir};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LayoutChange {
    pub message: String,
    pub apply_visibility: bool,
    pub reveal: Option<DockSlot>,
}

impl LayoutChange {
    fn new(message: String) -> Self {
        Self {
            message,
            apply_visibility: false,
            reveal: None,
        }
    }

    fn applying(message: String) -> Self {
        Self {
            message,
            apply_visibility: true,
            reveal: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReloadOutcome {
    pub changed: bool,
    pub apply_visibility: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSummary {
    pub name: String,
    pub builtin: bool,
    pub active: bool,
    pub file: Option<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Active {
    Builtin(&'static str),
    User(String),
}

#[derive(Debug, Clone)]
pub struct LayoutProfiles {
    registry: PanelRegistry,
    store: ProfileStore,
    active: Active,
    dir_error: Option<String>,
    load_warning: Option<String>,
}

impl LayoutProfiles {
    #[must_use]
    pub fn load(dir: Option<PathBuf>, active: Option<&str>) -> Self {
        let mut profiles = Self {
            registry: PanelRegistry::with_builtins(),
            store: ProfileStore::new(dir),
            active: Active::Builtin(default_profile().name_static()),
            dir_error: None,
            load_warning: None,
        };
        profiles.reload();
        if let Some(name) = active.map(str::trim).filter(|n| !n.is_empty()) {
            match profiles.lookup(name) {
                Some(found) => profiles.active = found,
                None => {
                    profiles.load_warning = Some(format!(
                        "layout “{name}” was not found; using {}",
                        default_profile().name
                    ));
                }
            }
        }
        profiles
    }

    #[must_use]
    pub fn registry(&self) -> &PanelRegistry {
        &self.registry
    }

    pub fn register_panel(&mut self, spec: PanelSpec) -> Result<(), String> {
        self.registry.register(spec)?;
        self.store.reparse_all(&self.registry);
        Ok(())
    }

    pub fn unregister_panel(&mut self, id: &str) -> Result<(), String> {
        self.registry.unregister(id)?;
        self.store.reparse_all(&self.registry);
        Ok(())
    }

    #[must_use]
    pub fn dir(&self) -> Option<PathBuf> {
        self.store.dir().map(PathBuf::from)
    }

    #[must_use]
    pub fn active(&self) -> &LayoutProfile {
        match &self.active {
            Active::Builtin(name) => builtin::builtin(name).unwrap_or_else(default_profile),
            Active::User(file) => self
                .store
                .entry(file)
                .and_then(|entry| entry.usable())
                .unwrap_or_else(|| default_profile()),
        }
    }

    #[must_use]
    pub fn active_name(&self) -> &str {
        &self.active().name
    }

    #[must_use]
    pub fn is_builtin_active(&self) -> bool {
        matches!(self.active, Active::Builtin(_))
    }

    #[must_use]
    pub fn active_file(&self) -> Option<&str> {
        match &self.active {
            Active::User(file) => Some(file),
            Active::Builtin(_) => None,
        }
    }

    #[must_use]
    pub fn summaries(&self) -> Vec<ProfileSummary> {
        let builtins = builtin_profiles().iter().map(|profile| ProfileSummary {
            name: profile.name.clone(),
            builtin: true,
            active: self.active == Active::Builtin(profile.name_static()),
            file: None,
            problem: None,
        });
        let users = self.store.entries().map(|entry| ProfileSummary {
            name: entry
                .profile
                .as_ref()
                .map_or_else(|| entry.file.clone(), |p| p.name.clone()),
            builtin: false,
            active: self.active == Active::User(entry.file.clone()),
            file: Some(entry.file.clone()),
            problem: entry.problem(),
        });
        builtins.chain(users).collect()
    }

    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings: Vec<String> = self
            .dir_error
            .iter()
            .chain(self.load_warning.iter())
            .cloned()
            .collect();
        for entry in self.store.entries() {
            if let Some(problem) = entry.problem() {
                let kept = if entry.profile.is_some() && entry.error.is_some() {
                    " (keeping the last good version)"
                } else {
                    ""
                };
                warnings.push(format!("{}: {problem}{kept}", entry.file));
            }
        }
        warnings
    }

    pub fn reload(&mut self) -> ReloadOutcome {
        let scan = match self.store.dir() {
            Some(dir) => scan_dir(dir),
            None => Ok(DirScan::new()),
        };
        self.apply_scan(scan)
    }

    pub fn apply_scan(&mut self, scan: Result<DirScan, String>) -> ReloadOutcome {
        let scan = match scan {
            Ok(scan) => scan,
            Err(err) => {
                let changed = self.dir_error.as_deref() != Some(err.as_str());
                self.dir_error = Some(err.clone());
                return ReloadOutcome {
                    changed,
                    apply_visibility: false,
                    message: changed.then_some(err),
                };
            }
        };
        self.dir_error = None;
        let delta = self.store.apply_scan(scan, &self.registry);
        if delta.is_empty() {
            return ReloadOutcome::default();
        }
        self.reload_outcome(&delta)
    }

    fn reload_outcome(&mut self, delta: &ScanDelta) -> ReloadOutcome {
        let mut messages = Vec::new();
        let mut apply_visibility = false;
        if let Active::User(file) = self.active.clone() {
            if delta.removed.contains(&file) || self.store.entry(&file).is_none() {
                self.active = Active::Builtin(default_profile().name_static());
                messages.push(format!(
                    "Layout file {file} was removed; switched to {}",
                    default_profile().name
                ));
                apply_visibility = true;
            } else if delta.changed.contains(&file) {
                messages.push(format!("Reloaded layout “{}”", self.active_name()));
                apply_visibility = true;
            }
        }
        for file in &delta.failed {
            if let Some(problem) = self.store.entry(file).and_then(|e| e.problem()) {
                messages.push(format!("Layout file {file} is invalid: {problem}"));
            }
        }
        if messages.is_empty() && !delta.changed.is_empty() {
            messages.push(format!("Reloaded {} layout file(s)", delta.changed.len()));
        }
        ReloadOutcome {
            changed: true,
            apply_visibility,
            message: (!messages.is_empty()).then(|| messages.join(" · ")),
        }
    }

    fn lookup(&self, name: &str) -> Option<Active> {
        if let Some(profile) = builtin::builtin(name) {
            return Some(Active::Builtin(profile.name_static()));
        }
        self.store
            .find_by_name(name)
            .map(|entry| Active::User(entry.file.clone()))
    }

    fn available(&self) -> Vec<Active> {
        builtin_profiles()
            .iter()
            .map(|p| Active::Builtin(p.name_static()))
            .chain(
                self.store
                    .entries()
                    .filter(|e| e.usable().is_some())
                    .map(|e| Active::User(e.file.clone())),
            )
            .collect()
    }

    fn available_names(&self) -> String {
        self.summaries()
            .into_iter()
            .filter(|s| s.problem.is_none())
            .map(|s| s.name)
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn switch(&mut self, name: Option<&str>) -> Result<LayoutChange, String> {
        let target = match name {
            Some(name) => self.lookup(name).ok_or_else(|| {
                format!(
                    "no layout named “{}” (available: {})",
                    name.trim(),
                    self.available_names()
                )
            })?,
            None => {
                let all = self.available();
                let index = all.iter().position(|a| *a == self.active).unwrap_or(0);
                all[(index + 1) % all.len()].clone()
            }
        };
        self.active = target;
        self.load_warning = None;
        Ok(LayoutChange::applying(format!(
            "Switched to layout “{}”",
            self.active_name()
        )))
    }

    fn name_taken(&self, name: &str) -> bool {
        builtin::builtin(name).is_some()
            || self.store.entries().any(|entry| {
                entry
                    .profile
                    .as_ref()
                    .is_some_and(|p| p.name.eq_ignore_ascii_case(name.trim()))
            })
    }

    fn unique_copy_name(&self, source: &str) -> String {
        let base: String = source.chars().take(MAX_PROFILE_NAME_CHARS - 8).collect();
        let first = format!("{} Copy", base.trim_end());
        let mut candidate = first.clone();
        let mut n = 2;
        while self.name_taken(&candidate) {
            candidate = format!("{first} {n}");
            n += 1;
        }
        candidate
    }

    pub fn duplicate(&mut self, name: Option<&str>) -> Result<LayoutChange, String> {
        let source = self.active().clone();
        let name = match name {
            Some(raw) => {
                let name = validate_profile_name(raw)?;
                if self.name_taken(&name) {
                    return Err(format!("a layout named “{name}” already exists"));
                }
                name
            }
            None => self.unique_copy_name(&source.name),
        };
        let based_on = if self.is_builtin_active() {
            Some(source.name.clone())
        } else {
            source.based_on.clone()
        };
        let copy = LayoutProfile {
            name,
            based_on,
            ..source.clone()
        };
        let file = self.store.allocate_file_name(&copy.name);
        self.store.write(&file, &copy)?;
        self.active = Active::User(file.clone());
        Ok(LayoutChange::new(format!(
            "Saved “{}” as a copy of “{}” ({file})",
            copy.name, source.name
        )))
    }

    fn editable(&mut self) -> Result<(String, LayoutProfile, String), String> {
        if self.is_builtin_active() {
            let created = self.duplicate(None)?;
            let file = self.active_file().unwrap_or_default().to_owned();
            return Ok((
                file,
                self.active().clone(),
                format!("{} · ", created.message),
            ));
        }
        let file = self.active_file().unwrap_or_default().to_owned();
        let entry = self
            .store
            .entry(&file)
            .ok_or_else(|| format!("layout file {file} no longer exists"))?;
        if let Some(err) = &entry.error {
            return Err(format!(
                "{file} has errors ({err}); fix the file or run layout.reset"
            ));
        }
        let profile = entry
            .usable()
            .cloned()
            .ok_or_else(|| entry.problem().unwrap_or_default())?;
        Ok((file, profile, String::new()))
    }

    pub fn toggle_panel(
        &mut self,
        panel: &str,
        dock: Option<DockSlot>,
    ) -> Result<LayoutChange, String> {
        let spec = self.registry.get(panel.trim()).cloned().ok_or_else(|| {
            format!(
                "unknown panel `{}` (known: {})",
                panel.trim(),
                self.registry.known_ids()
            )
        })?;
        let target = dock.unwrap_or_else(|| spec.default_dock());
        if !spec.allows(target) {
            return Err(format!(
                "panel `{}` cannot be placed in the {} dock",
                spec.id,
                target.id()
            ));
        }
        let (file, mut profile, prefix) = self.editable()?;
        let current = profile.docks.dock_of(&spec.id);
        if let Some(slot) = current {
            profile.docks.get_mut(slot).panels.retain(|p| *p != spec.id);
        }
        let showing = current.is_none() || (current != Some(target) && dock.is_some());
        if showing {
            let target_dock = profile.docks.get_mut(target);
            target_dock.panels.push(spec.id.clone());
            target_dock.visible = true;
        }
        self.store.write(&file, &profile)?;
        let verb = if showing { "Showing" } else { "Hid" };
        Ok(LayoutChange {
            message: format!("{prefix}{verb} {} in “{}”", spec.title, profile.name),
            apply_visibility: false,
            reveal: showing.then_some(target),
        })
    }

    pub fn resize(&mut self, slot: DockSlot, size: f32) -> Result<LayoutChange, String> {
        if !size.is_finite() || size <= 0.0 {
            return Err("dock size must be a positive number of pixels".to_owned());
        }
        let clamped = slot.clamp_size(size);
        let (file, mut profile, prefix) = self.editable()?;
        profile.docks.get_mut(slot).size = clamped;
        self.store.write(&file, &profile)?;
        let (min, max) = slot.size_range();
        let limited = if (clamped - size).abs() > f32::EPSILON {
            format!(" (limited to {min:.0}–{max:.0})")
        } else {
            String::new()
        };
        Ok(LayoutChange::new(format!(
            "{prefix}{} dock set to {clamped:.0} px in “{}”{limited}",
            slot.id(),
            profile.name
        )))
    }

    pub fn show_dock(&mut self, slot: DockSlot) -> Result<LayoutChange, String> {
        if self.active().docks.get(slot).visible {
            return Ok(LayoutChange::new(format!("{} dock is visible", slot.id())));
        }
        let (file, mut profile, prefix) = self.editable()?;
        profile.docks.get_mut(slot).visible = true;
        self.store.write(&file, &profile)?;
        Ok(LayoutChange::new(format!(
            "{prefix}Showing the {} dock in “{}”",
            slot.id(),
            profile.name
        )))
    }

    pub fn reset(&mut self) -> Result<LayoutChange, String> {
        let file = match &self.active {
            Active::Builtin(name) => {
                return Ok(LayoutChange::applying(format!(
                    "Restored built-in layout “{name}”"
                )));
            }
            Active::User(file) => file.clone(),
        };
        let current = self
            .store
            .entry(&file)
            .and_then(|entry| entry.profile.clone())
            .ok_or_else(|| format!("layout file {file} has no readable version to reset"))?;
        let origin = builtin::origin_of(current.based_on.as_deref());
        let restored = LayoutProfile {
            docks: origin.docks.clone(),
            ..current
        };
        self.store.write(&file, &restored)?;
        Ok(LayoutChange::applying(format!(
            "Reset “{}” to built-in “{}”",
            restored.name, origin.name
        )))
    }

    pub fn delete(&mut self, name: &str) -> Result<LayoutChange, String> {
        if builtin::builtin(name).is_some() {
            return Err(format!(
                "“{}” is a built-in layout and cannot be deleted",
                name.trim()
            ));
        }
        let entry = self
            .store
            .find_by_name(name)
            .ok_or_else(|| format!("no user layout named “{}”", name.trim()))?;
        let file = entry.file.clone();
        let origin = builtin::origin_of(entry.profile.as_ref().and_then(|p| p.based_on.as_deref()));
        self.store.remove(&file)?;
        let mut change = LayoutChange::new(format!("Deleted layout “{}” ({file})", name.trim()));
        if self.active == Active::User(file) {
            self.active = Active::Builtin(origin.name_static());
            change
                .message
                .push_str(&format!("; switched to “{}”", origin.name));
            change.apply_visibility = true;
        }
        Ok(change)
    }
}

impl LayoutProfile {
    fn name_static(&self) -> &'static str {
        builtin_profiles()
            .iter()
            .find(|p| p.name == self.name)
            .map_or(builtin::BUILTIN_DEFAULT, |p| p.name.as_str())
    }
}
