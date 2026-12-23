use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, rgb};

use super::super::remote_view::link_dot;
use super::super::team_workspace::button;
use super::super::{WellsAppView, with_hit_target};
use super::SpaceModalField;
use super::machine_field::{choice_text, tone_color};
use super::render::{InputSpec, field_frame, labeled};
use crate::machines::{AddMachineForm, MachineChoice};

impl WellsAppView {
    fn selected_space_choice(&self) -> MachineChoice {
        let alias = self.space_modal.machine.trim();
        if alias.is_empty() {
            return MachineChoice::Local;
        }
        self.space_modal
            .choices
            .iter()
            .find(|c| c.alias().is_some_and(|a| a.eq_ignore_ascii_case(alias)))
            .cloned()
            .unwrap_or_else(|| MachineChoice::Registered {
                alias: alias.to_owned(),
                host: String::new(),
                port: None,
            })
    }

    fn render_space_machine_box(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let choice = self.selected_space_choice();
        let focused = self.space_modal.focus == SpaceModalField::Machine;
        let id = "space-form-machine";
        let field = field_frame(chrome, id, focused)
            .gap_2()
            .cursor_pointer()
            .on_click(cx.listener(|view, _, window, cx| {
                view.focus_handle.focus(window, cx);
                view.space_modal.focus = SpaceModalField::Machine;
                view.space_modal.select_all = false;
                cx.notify();
            }))
            .child(link_dot(self.space_choice_color(&choice)))
            .child(choice_text(chrome, &choice))
            .child(div().text_color(rgb(chrome.text_muted)).child("Change ▾"));
        labeled(chrome, "Machine", with_hit_target(field, id))
    }

    fn render_space_machine_status(&self, cx: &mut Context<Self>) -> Option<Div> {
        let alias = self.space_modal.machine.trim().to_owned();
        if alias.is_empty() || self.space_modal.add_form.is_some() {
            return None;
        }
        let chrome = self.workspace_chrome();
        let (color, text) = match self.machines.states.get(&alias) {
            Some(state) => (
                tone_color(chrome, state.tone()),
                format!("{} · {}", state.label(), state.detail()),
            ),
            None => (chrome.text_muted, "Not checked yet.".to_owned()),
        };
        let retest = button(chrome, "space-machine-retest", "Test again")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.check_machine(&alias, cx);
                cx.notify();
            }));
        Some(
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .id("space-machine-status")
                        .flex_1()
                        .min_w(gpui::px(0.0))
                        .text_xs()
                        .text_color(rgb(color))
                        .child(text),
                )
                .child(retest.flex_none()),
        )
    }

    fn install_note(&self, text: String) -> Div {
        div()
            .text_xs()
            .text_color(rgb(self.workspace_chrome().text_muted))
            .child(text)
    }

    fn render_space_install_confirm(&self, text: String, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let confirm = button(chrome, "space-machine-install-confirm", "Install")
            .text_color(rgb(chrome.accent))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.confirm_wells_install(cx);
                cx.notify();
            }));
        let cancel = button(chrome, "space-machine-install-cancel", "Cancel")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| {
                view.cancel_wells_install();
                cx.notify();
            }));
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.install_note(text).flex_1())
            .child(cancel.flex_none())
            .child(confirm.flex_none())
    }

    fn render_space_install_steps(&self, alias: &str) -> Div {
        let steps = self
            .machines
            .install_steps
            .get(alias)
            .cloned()
            .unwrap_or_default();
        let done = steps.len().saturating_sub(1);
        let lines = steps.into_iter().enumerate().map(|(index, step)| {
            self.install_note(format!("{} {step}", if index < done { "✓" } else { "…" }))
        });
        div().flex().flex_col().children(lines)
    }

    fn render_space_install(&self, alias: &str, cx: &mut Context<Self>) -> Option<Div> {
        if let Some(text) = self.install_confirm_text(alias) {
            return Some(self.render_space_install_confirm(text, cx));
        }
        if self.machines.is_installing(alias) {
            return Some(self.render_space_install_steps(alias));
        }
        let action = self.wells_action_for(alias)?;
        let target = alias.to_owned();
        let chrome = self.workspace_chrome();
        let start = button(chrome, "space-machine-install", action.label())
            .text_color(rgb(chrome.accent))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.request_wells_install(&target);
                cx.notify();
            }));
        Some(div().flex().justify_end().child(start))
    }

    fn space_add_cell(&self, spec: InputSpec<'_>, cx: &mut Context<Self>) -> Div {
        div().flex_1().child(self.render_space_input(spec, cx))
    }

    fn space_add_row(&self, pair: [InputSpec<'_>; 2], cx: &mut Context<Self>) -> Div {
        let [left, right] = pair;
        div()
            .flex()
            .gap_2()
            .child(self.space_add_cell(left, cx))
            .child(self.space_add_cell(right, cx))
    }

    fn render_space_add_inputs(&self, form: &AddMachineForm, cx: &mut Context<Self>) -> Div {
        let alias_hint = form.default_alias().map_or_else(
            || "From the host".to_owned(),
            |a| format!("Defaults to {a}"),
        );
        let spec = InputSpec::new;
        use SpaceModalField::{AddAlias, AddHost, AddPort, AddUser};
        let top = [
            spec(
                "space-add-host",
                "Host or IP",
                "gpu.example.com or 10.0.0.5",
                &form.host,
                AddHost,
            ),
            spec(
                "space-add-port",
                "Port (optional)",
                "22",
                &form.port,
                AddPort,
            ),
        ];
        let bottom = [
            spec(
                "space-add-user",
                "User (optional)",
                "Your SSH user",
                &form.user,
                AddUser,
            ),
            spec(
                "space-add-alias",
                "Alias (optional)",
                &alias_hint,
                &form.alias,
                AddAlias,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.space_add_row(top, cx))
            .child(self.space_add_row(bottom, cx))
    }

    fn render_space_add_actions(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .child(
                button(chrome, "space-add-cancel", "Cancel")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.cancel_space_add_machine();
                        cx.notify();
                    })),
            )
            .child(
                button(chrome, "space-add-submit", "Add & Connect")
                    .text_color(rgb(chrome.accent))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.submit_space_add_machine(cx);
                        cx.notify();
                    })),
            )
    }

    fn render_space_add_form(
        &self,
        form: &AddMachineForm,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        div()
            .id("space-add-form")
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(chrome.border))
            .child(self.render_space_add_inputs(form, cx))
            .child(div().text_xs().text_color(rgb(chrome.text_muted)).child(
                "Wells connects with your SSH keys and never accepts an unknown host key for you.",
            ))
            .when_some(self.space_modal.add_error.clone(), |el, err| {
                el.child(
                    div()
                        .id("space-add-error")
                        .text_xs()
                        .text_color(rgb(chrome.accent_red))
                        .child(err),
                )
            })
            .child(self.render_space_add_actions(cx))
    }

    pub(super) fn render_space_machine_field(&self, cx: &mut Context<Self>) -> Div {
        let mut column = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.render_space_machine_box(cx));
        let modal = &self.space_modal;
        if let Some(form) = modal.add_form.clone() {
            column = column.child(self.render_space_add_form(&form, cx));
        } else if modal.focus == SpaceModalField::Machine {
            column = column.child(self.render_space_machine_list(cx));
        }
        let alias = modal.machine.trim().to_owned();
        let install = (!alias.is_empty() && modal.add_form.is_none())
            .then(|| self.render_space_install(&alias, cx))
            .flatten();
        column
            .children(self.render_space_machine_status(cx))
            .children(install)
    }
}
