use gpui::{AnyElement, Context, Div, KeyDownEvent, div, prelude::*, px, rgb};
use wells_core::{MachineConfig, SshConfigHost};

use super::super::WellsAppView;
use super::super::remote_view::{link_color, link_dot};
use super::super::spaces::tone_color;
use super::widgets::{action, group, info_line, primary, row, status_text};
use crate::theme::ThemePalette;

fn endpoint(config: &MachineConfig) -> String {
    match config.port {
        Some(port) => format!("{}:{port}", config.host),
        None => config.host.clone(),
    }
}

impl WellsAppView {
    pub(super) fn render_machines_page(
        &self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut page = vec![
            info_line(
                p,
                "settings-machines-about",
                p.text_secondary,
                "Machines Wells can open Spaces on over SSH. Removing one only forgets it here; its sessions keep running.",
            )
            .into_any_element(),
        ];
        let center = &self.machines;
        let notice = center
            .settings
            .notice
            .clone()
            .map(|(error, text)| {
                (
                    if error {
                        p.accent_red
                    } else {
                        p.accent_emerald
                    },
                    text,
                )
            })
            .or_else(|| center.load_error.clone().map(|text| (p.accent_amber, text)));
        if let Some((color, text)) = notice {
            page.push(info_line(p, "settings-machines-notice", color, text).into_any_element());
        }
        page.push(group(p, "Machines", self.machine_rows(p, cx)).into_any_element());
        page.push(group(p, "From SSH config", self.ssh_import_rows(p, cx)).into_any_element());
        page
    }

    fn machine_status(&self, p: ThemePalette, alias: &str) -> (u32, String) {
        if let Some(state) = self.machines.states.get(alias) {
            return (tone_color(p, state.tone()), state.label().to_owned());
        }
        match self.remote.status(alias) {
            Some(status) => (link_color(p, Some(status)), status.label()),
            None => (p.text_muted, "Not tested".to_owned()),
        }
    }

    fn machine_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let machines = self.machines.registered.clone();
        if machines.is_empty() {
            return vec![
                row(
                    p,
                    "No machines yet",
                    "Add one from New Space › Machine › Add machine…, or import a host below.",
                    div(),
                )
                .into_any_element(),
            ];
        }
        machines
            .iter()
            .map(|config| self.machine_row(p, config, cx).into_any_element())
            .collect()
    }

    fn machine_row(&self, p: ThemePalette, config: &MachineConfig, cx: &mut Context<Self>) -> Div {
        let alias = config.alias.clone();
        let (color, status) = self.machine_status(p, &alias);
        let mut description = format!("{} · {status}", endpoint(config));
        if let Some(state) = self.machines.states.get(&alias) {
            description = format!("{} · {}", endpoint(config), state.detail());
        }
        let controls = match &self.machines.settings.renaming {
            Some((old, draft)) if *old == alias => self.rename_controls(p, draft, cx),
            _ if self.machines.settings.confirm_remove.as_deref() == Some(alias.as_str()) => {
                self.remove_controls(p, &alias, cx)
            }
            _ if self.install_confirm_text(&alias).is_some() => {
                self.install_controls(p, &alias, cx)
            }
            _ => self.machine_actions(p, &alias, cx),
        };
        row(
            p,
            alias.clone(),
            description,
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(link_dot(color))
                .child(div().w(px(4.0)))
                .child(controls),
        )
    }

    fn machine_actions(&self, p: ThemePalette, alias: &str, cx: &mut Context<Self>) -> Div {
        let id = |verb: &str| format!("settings-machine-{verb}-{alias}");
        let (test, rename, remove, space) = (
            alias.to_owned(),
            alias.to_owned(),
            alias.to_owned(),
            alias.to_owned(),
        );
        let install = self.wells_action_for(alias).map(|wells| {
            let target = alias.to_owned();
            primary(p, id("install"), wells.label()).on_click(cx.listener(move |view, _, _, cx| {
                view.request_wells_install(&target);
                cx.notify();
            }))
        });
        div()
            .flex()
            .gap_1()
            .children(install)
            .child(
                action(p, id("test"), "Test").on_click(cx.listener(move |view, _, _, cx| {
                    view.check_machine(&test, cx);
                    cx.notify();
                })),
            )
            .child(action(p, id("rename"), "Rename").on_click(cx.listener(
                move |view, _, _, cx| {
                    view.machines.settings.renaming = Some((rename.clone(), rename.clone()));
                    view.machines.settings.confirm_remove = None;
                    cx.notify();
                },
            )))
            .child(action(p, id("remove"), "Remove").on_click(cx.listener(
                move |view, _, _, cx| {
                    view.machines.settings.confirm_remove = Some(remove.clone());
                    view.machines.settings.renaming = None;
                    cx.notify();
                },
            )))
            .child(primary(p, id("space"), "New Space").on_click(cx.listener(
                move |view, _, window, cx| {
                    view.cancel_preferences_and_close(window);
                    view.open_create_space_on_machine(&space, cx);
                    view.focus_handle.focus(window, cx);
                    cx.notify();
                },
            )))
    }

    fn rename_controls(&self, p: ThemePalette, draft: &str, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("settings-machine-rename-input")
                    .w(px(140.0))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.accent))
                    .bg(rgb(p.bg_input))
                    .text_xs()
                    .child(format!("{draft}▏")),
            )
            .child(
                action(p, "settings-machine-rename-save", "Save").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.commit_machine_rename(cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                action(p, "settings-machine-rename-cancel", "Cancel").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.machines.settings.renaming = None;
                        cx.notify();
                    },
                )),
            )
    }

    fn remove_controls(&self, p: ThemePalette, alias: &str, cx: &mut Context<Self>) -> Div {
        let target = alias.to_owned();
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(status_text(p.text_muted, "Sessions there keep running."))
            .child(
                action(p, "settings-machine-remove-confirm", "Remove")
                    .text_color(rgb(p.accent_red))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.machines.settings.confirm_remove = None;
                        let result = view.remove_machine(&target, cx);
                        view.machines.settings.notice = Some(match result {
                            Ok(alias) => (
                                false,
                                format!("Removed {alias}. Its sessions keep running there."),
                            ),
                            Err(err) => (true, err),
                        });
                        cx.notify();
                    })),
            )
            .child(
                action(p, "settings-machine-remove-cancel", "Cancel").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.machines.settings.confirm_remove = None;
                        cx.notify();
                    },
                )),
            )
    }

    fn install_controls(&self, p: ThemePalette, alias: &str, cx: &mut Context<Self>) -> Div {
        let text = self.install_confirm_text(alias).unwrap_or_default();
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .max_w(px(320.0))
                    .child(status_text(p.text_muted, text)),
            )
            .child(
                primary(p, "settings-machine-install-confirm", "Install").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.confirm_wells_install(cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                action(p, "settings-machine-install-cancel", "Cancel").on_click(cx.listener(
                    |view, _, _, cx| {
                        view.cancel_wells_install();
                        cx.notify();
                    },
                )),
            )
    }

    fn ssh_import_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let hosts = self.machines.unregistered();
        if hosts.is_empty() {
            return vec![
                row(
                    p,
                    "Nothing new to import",
                    "Hosts in ~/.ssh/config that Wells doesn't know yet show up here.",
                    div(),
                )
                .into_any_element(),
            ];
        }
        hosts
            .into_iter()
            .map(|host| self.ssh_import_row(p, host, cx).into_any_element())
            .collect()
    }

    fn ssh_import_row(&self, p: ThemePalette, host: SshConfigHost, cx: &mut Context<Self>) -> Div {
        let destination = host
            .ssh_destination()
            .unwrap_or_else(|_| host.alias.clone());
        let id = format!("settings-machine-import-{}", host.alias);
        let label = host.alias.clone();
        row(
            p,
            label,
            destination,
            action(p, id, "Add").on_click(cx.listener(move |view, _, _, cx| {
                let result = view.import_machine(&host);
                view.machines.settings.notice = Some(match result {
                    Ok(alias) => (
                        false,
                        format!("Added {alias}. Test it to check the connection."),
                    ),
                    Err(err) => (true, err),
                });
                cx.notify();
            })),
        )
    }

    fn commit_machine_rename(&mut self, cx: &mut Context<Self>) {
        let Some((old, draft)) = self.machines.settings.renaming.take() else {
            return;
        };
        let result = self.rename_machine(&old, &draft, cx);
        self.machines.settings.notice = Some(match result {
            Ok(new) => (false, format!("Renamed {old} to {new}.")),
            Err(err) => {
                self.machines.settings.renaming = Some((old, draft));
                (true, err)
            }
        });
    }

    pub(in crate::ui) fn handle_machine_settings_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let ks = &event.keystroke;
        let (cmd, ctrl) = (ks.modifiers.platform, ks.modifiers.control);
        if cmd || ctrl {
            return false;
        }
        let key = ks.key.as_str();
        if key == "escape" && self.machines.settings.confirm_remove.take().is_some() {
            return true;
        }
        if key == "escape" && self.machines.settings.confirm_install.take().is_some() {
            return true;
        }
        let Some((_, draft)) = self.machines.settings.renaming.as_mut() else {
            return false;
        };
        match key {
            "escape" => self.machines.settings.renaming = None,
            "enter" | "return" => self.commit_machine_rename(cx),
            "backspace" => {
                draft.pop();
            }
            _ => match ks
                .key_char
                .as_deref()
                .filter(|t| !t.chars().any(char::is_control))
            {
                Some(text) => draft.push_str(text),
                None => return false,
            },
        }
        true
    }
}
