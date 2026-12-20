//! `devtools.*` desktop and palette actions, the ⌘⇧K toggle, keys while the page is open, and
//! the writes to `devtools.json` (F57, ADR-0044).

use std::collections::BTreeMap;

use gpui::{Context, KeyDownEvent};

use super::WellsAppView;
use super::devtools_ui::{DevSection, Load, LogTarget, is_devtools_action};
use crate::devtools::config::validate_link_url;
use crate::devtools::{DevSource, DevToolsConfig, localhost_url, save_config};
use crate::keymap::{ActionContext, KeyChord, ShortcutAction};
use crate::review::{OpenPlan, ReviewOptions, launch};

fn parse_bool(raw: Option<&String>) -> Result<bool, String> {
    match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        None | Some("true" | "1" | "yes" | "on") => Ok(true),
        Some("false" | "0" | "no" | "off") => Ok(false),
        Some(other) => Err(format!("expected true or false, not `{other}`")),
    }
}

fn required<'a>(params: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str, String> {
    params
        .get(key)
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

impl WellsAppView {
    pub(super) fn open_devtools(&mut self, section: Option<DevSection>) {
        self.close_overlays();
        self.devtools_default_namespace();
        let ui = &mut self.panels.devtools;
        ui.open = true;
        if let Some(section) = section {
            ui.section = section;
        }
    }

    pub(super) fn toggle_devtools(&mut self) {
        if self.panels.devtools.open {
            self.panels.devtools.close();
        } else {
            self.open_devtools(None);
        }
    }

    pub(super) fn show_devtools_section(&mut self, section: DevSection, cx: &mut Context<Self>) {
        self.panels.devtools.section = section;
        self.panels.devtools.filter_focused = false;
        if section == DevSection::Logs {
            self.refresh_wells_log_list();
        }
        if section == DevSection::Resources {
            self.load_devtools_resources(cx);
        }
        self.tick_devtools(cx);
    }

    fn update_devtools_config(
        &mut self,
        change: impl FnOnce(&DevToolsConfig) -> Result<DevToolsConfig, String>,
    ) -> Result<(), String> {
        let dir = self
            .panels
            .devtools
            .config_dir
            .clone()
            .ok_or("cannot find the Wells config dir: set HOME or WELLS_CONFIG_DIR")?;
        let next = change(&self.panels.devtools.config)?;
        save_config(&dir, &next)?;
        self.panels.devtools.config = next;
        Ok(())
    }

    pub(super) fn set_devtools_source(
        &mut self,
        source: DevSource,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.update_devtools_config(|c| Ok(c.with_source(source, enabled)))?;
        let ui = &mut self.panels.devtools;
        match (source, enabled) {
            (DevSource::Kubernetes, _) => {
                ui.reset_kube();
            }
            (DevSource::Docker, _) => {
                ui.containers = Load::Idle;
                if matches!(ui.log_target, Some(LogTarget::Container(_))) {
                    ui.log_target = None;
                    ui.log_lines = Load::Idle;
                }
            }
        }
        ui.notice = Some(if enabled {
            format!("{} is on (read-only).", source.label())
        } else {
            format!("{} is off; Wells will not run it.", source.label())
        });
        if enabled {
            self.refresh_devtools_section(cx);
            self.tick_devtools(cx);
        }
        Ok(())
    }

    pub(super) fn open_devtools_link(&mut self, name: &str) -> Result<String, String> {
        let url = self
            .panels
            .devtools
            .config
            .link(name)
            .map(|l| l.url.clone())
            .ok_or_else(|| format!("no link named `{name}`"))?;
        self.open_in_browser(&validate_link_url(&url)?)
    }

    pub(super) fn open_devtools_port(&mut self, port: u16) -> Result<String, String> {
        let listening = self
            .panels
            .devtools
            .ports
            .ready()
            .is_some_and(|ports| ports.iter().any(|p| p.port == port && p.local_http()));
        if !listening {
            return Err(format!(
                "port {port} is not listening on localhost (refresh Local services)"
            ));
        }
        self.open_in_browser(&localhost_url(port))
    }

    fn open_in_browser(&mut self, url: &str) -> Result<String, String> {
        let env = self.devtools_env();
        let program = env.locate_named("open").ok_or("`open` is not on PATH")?;
        let plan = OpenPlan {
            program,
            args: vec![url.to_owned()],
            label: "browser".to_owned(),
        };
        launch(
            &plan,
            &ReviewOptions::with_search_path(Some(&env.search_path)),
        )?;
        let message = format!("Opened {url}");
        self.panels.devtools.notice = Some(message.clone());
        Ok(message)
    }

    fn add_devtools_entry(&mut self, params: &BTreeMap<String, String>) -> Result<(), String> {
        let name = required(params, "name")?.to_owned();
        let path = params
            .get("path")
            .map(|p| p.trim())
            .filter(|p| !p.is_empty());
        let url = params
            .get("url")
            .map(|u| u.trim())
            .filter(|u| !u.is_empty());
        match (path, url) {
            (Some(path), None) => self.update_devtools_config(|c| c.with_log_file(&name, path)),
            (None, Some(url)) => self.update_devtools_config(|c| c.with_link(&name, url)),
            _ => Err("give exactly one of path or url".to_owned()),
        }?;
        self.panels.devtools.notice = Some(format!("Saved log entry `{name}`."));
        Ok(())
    }

    fn remove_devtools_entry(&mut self, name: &str) -> Result<(), String> {
        self.update_devtools_config(|c| c.without_entry(name))?;
        if self.panels.devtools.log_target == Some(LogTarget::File(name.to_owned())) {
            self.panels.devtools.log_target = None;
            self.panels.devtools.log_lines = Load::Idle;
        }
        Ok(())
    }

    fn log_target_from(&mut self, params: &BTreeMap<String, String>) -> Result<LogTarget, String> {
        let name = params.get("name").map(|n| n.trim().to_owned());
        let named = || {
            name.clone()
                .filter(|n| !n.is_empty())
                .ok_or("name is required")
        };
        Ok(match required(params, "source")? {
            "wells" => LogTarget::Wells(match name.filter(|n| !n.is_empty()) {
                Some(n) => n,
                None => self.default_wells_log().ok_or("no Wells logs yet")?,
            }),
            "file" => LogTarget::File(named()?),
            "pod" => LogTarget::Pod {
                name: named()?,
                container: params.get("container").cloned().filter(|c| !c.is_empty()),
            },
            "container" => LogTarget::Container(named()?),
            other => {
                return Err(format!(
                    "unknown log source `{other}` (wells, file, pod, container)"
                ));
            }
        })
    }

    pub(super) fn default_wells_log(&mut self) -> Option<String> {
        self.refresh_wells_log_list();
        let logs = &self.panels.devtools.wells_logs;
        logs.iter()
            .find(|f| f.name == "daemon.log")
            .or_else(|| logs.first())
            .map(|f| f.name.clone())
    }

    fn run_devtools_logs(
        &mut self,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let target = self.log_target_from(params)?;
        let follow = match params.get("follow") {
            Some(raw) => parse_bool(Some(raw))?,
            None => false,
        };
        self.open_devtools(Some(target.section()));
        if let Some(filter) = params.get("filter") {
            filter.trim().clone_into(&mut self.panels.devtools.filter);
        }
        self.load_devtools_logs(target, false, cx)?;
        self.panels.devtools.follow = follow;
        Ok(())
    }

    fn run_devtools_open(
        &mut self,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let section = params
            .get("section")
            .map(|s| DevSection::parse(s))
            .transpose()?;
        self.open_devtools(section);
        match section {
            Some(section) => self.show_devtools_section(section, cx),
            None => self.tick_devtools(cx),
        }
        Ok(())
    }

    fn run_devtools_link(&mut self, params: &BTreeMap<String, String>) -> Result<(), String> {
        match (params.get("name"), params.get("port")) {
            (Some(name), None) => self.open_devtools_link(name.trim()).map(|_| ()),
            (None, Some(port)) => {
                let port = port
                    .trim()
                    .parse::<u16>()
                    .map_err(|_| format!("`{port}` is not a port"))?;
                self.open_devtools_port(port).map(|_| ())
            }
            _ => Err("give exactly one of name or port".to_owned()),
        }
    }

    pub(super) fn run_devtools_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        let result = match action {
            ShortcutAction::DevToolsOpen => self.run_devtools_open(params, cx),
            ShortcutAction::DevToolsRefresh => {
                self.refresh_devtools_section(cx);
                Ok(())
            }
            ShortcutAction::DevToolsEnableSource => required(params, "source")
                .and_then(DevSource::parse)
                .and_then(|source| {
                    let enabled = parse_bool(params.get("enabled"))?;
                    self.set_devtools_source(source, enabled, cx)
                }),
            ShortcutAction::DevToolsSelect => self.select_kube(
                params.get("context").map(String::as_str),
                params.get("namespace").map(String::as_str),
                cx,
            ),
            ShortcutAction::DevToolsLogs => self.run_devtools_logs(params, cx),
            ShortcutAction::DevToolsDescribe => required(params, "kind").and_then(|kind| {
                let name = required(params, "name")?.to_owned();
                self.load_devtools_detail(kind, &name, cx)
            }),
            ShortcutAction::DevToolsCancel => {
                let stopped = self.panels.devtools.cancel_all();
                self.panels.devtools.notice = Some(format!("Cancelled {stopped} running load(s)."));
                Ok(())
            }
            ShortcutAction::DevToolsOpenLink => self.run_devtools_link(params),
            ShortcutAction::DevToolsAddEntry => self.add_devtools_entry(params),
            ShortcutAction::DevToolsRemoveEntry => {
                required(params, "name").and_then(|n| self.remove_devtools_entry(n))
            }
            _ => return None,
        };
        let id = crate::keymap::ActionRegistry::by_action(action).map_or("devtools", |s| s.id);
        Some(result.map_err(|err| format!("{id}: {err}")))
    }

    pub(super) fn dispatch_devtools_palette_action(
        &mut self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_devtools_action(action) {
            return false;
        }
        let result = match action {
            ShortcutAction::DevToolsOpen => {
                self.toggle_devtools();
                self.tick_devtools(cx);
                Ok(())
            }
            ShortcutAction::DevToolsRefresh | ShortcutAction::DevToolsCancel => self
                .run_devtools_action(action, &BTreeMap::new(), cx)
                .unwrap_or(Ok(())),
            _ => {
                self.open_devtools(None);
                self.panels.devtools.notice =
                    Some("Pick a source, object or entry on this page.".to_owned());
                Ok(())
            }
        };
        if let Err(err) = result {
            self.state.status_banner = Some(err);
        }
        true
    }

    pub(super) fn handle_devtools_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.panels.devtools.open {
            return false;
        }
        let ks = &event.keystroke;
        let (key, cmd, ctrl) = (ks.key.as_str(), ks.modifiers.platform, ks.modifiers.control);
        let chord = KeyChord::from_gpui_keystroke(
            cmd,
            ctrl,
            ks.modifiers.alt,
            ks.modifiers.shift,
            key,
            ks.key_char.as_deref(),
        );
        let action = chord
            .as_ref()
            .and_then(|c| self.keymap.resolve_chord(c, &[ActionContext::Global]));
        if action == Some(ShortcutAction::DevToolsOpen) {
            self.panels.devtools.close();
        } else if cmd && !matches!(key, "v") {
            return false;
        } else {
            self.devtools_text_key(key, cmd, ctrl, ks.key_char.as_deref(), cx);
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn devtools_text_key(
        &mut self,
        key: &str,
        cmd: bool,
        ctrl: bool,
        key_char: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.panels.devtools;
        match key {
            "escape" if ui.filter_focused => ui.filter_focused = false,
            "escape" => ui.close(),
            _ if !ui.filter_focused => {}
            "backspace" => {
                ui.filter.pop();
            }
            "v" if cmd => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.devtools_insert(&text);
                }
            }
            _ if !cmd && !ctrl => {
                let text = key_char.or((key == "space").then_some(" "));
                if let Some(text) = text.filter(|t| !t.chars().any(char::is_control)) {
                    self.devtools_insert(text);
                }
            }
            _ => {}
        }
    }

    pub(super) fn devtools_insert(&mut self, text: &str) {
        let ui = &mut self.panels.devtools;
        if ui.filter_focused {
            ui.filter.push_str(&text.replace(['\r', '\n'], " "));
        }
    }

    pub(super) fn devtools_text_focus(&self) -> bool {
        self.panels.devtools.open && self.panels.devtools.filter_focused
    }

    pub(super) fn devtools_state_summary(&self) -> Option<String> {
        let ui = &self.panels.devtools;
        let source = |s: DevSource, state: &str| {
            if ui.config.enabled(s) {
                format!("{}={state}", s.id())
            } else {
                format!("{}=off", s.id())
            }
        };
        let mut parts = vec![
            source(DevSource::Kubernetes, self.kube_state_key()),
            source(DevSource::Docker, ui.containers.state_key()),
            format!("ports={}", ui.ports.state_key()),
        ];
        if let Some(context) = ui.contexts.ready().and(ui.context.as_ref()) {
            parts.push(format!("context={context}"));
            parts.push(format!("namespace={}", self.kube_target().namespace));
        }
        if ui.open {
            parts.insert(0, format!("open:{}", ui.section.id()));
        }
        Some(parts.join(" "))
    }

    pub(super) fn kube_state_key(&self) -> &'static str {
        let ui = &self.panels.devtools;
        match (&ui.contexts, &ui.snapshot) {
            (Load::Ready(_), Load::Idle) => "contexts",
            (Load::Ready(_), snapshot) => snapshot.state_key(),
            (contexts, _) => contexts.state_key(),
        }
    }
}
