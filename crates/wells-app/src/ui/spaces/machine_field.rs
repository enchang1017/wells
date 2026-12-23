use gpui::{AnyElement, Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::super::remote_view::{link_color, link_dot};
use super::super::{ThemePalette, WellsAppView, with_hit_target};
use super::SpaceModalField;
use crate::machines::{
    AddMachineForm, MachineChoice, MachineState, Tone, build_choices, index_of_alias,
};

const RECENT_LIMIT: usize = 6;

pub(in crate::ui) fn tone_color(chrome: ThemePalette, tone: Tone) -> u32 {
    match tone {
        Tone::Good => chrome.accent_emerald,
        Tone::Busy | Tone::Warn => chrome.accent_amber,
        Tone::Bad => chrome.accent_red,
        Tone::Idle => chrome.text_muted,
    }
}

pub(super) fn choice_text(chrome: ThemePalette, choice: &MachineChoice) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_none()
                .text_color(rgb(chrome.text_primary))
                .font_weight(FontWeight::MEDIUM)
                .child(choice.label()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(rgb(chrome.text_muted))
                .child(choice.detail()),
        )
}

impl WellsAppView {
    pub(super) fn prepare_space_machine_picker(&mut self, alias: Option<&str>) {
        self.refresh_machines();
        self.rebuild_space_choices(alias.unwrap_or(""));
        let home = self.machines.env.local_home.clone();
        self.space_modal.folder.reset(home);
        self.space_modal.recent = self.recent_space_folders(None);
    }

    fn rebuild_space_choices(&mut self, alias: &str) {
        let choices = build_choices(&self.machines.registered, &self.machines.discovered);
        self.space_modal.picker_highlight = index_of_alias(&choices, alias);
        self.space_modal.choices = choices;
    }

    pub(super) fn select_space_machine(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(choice) = self.space_modal.choices.get(index).cloned() else {
            return;
        };
        self.space_modal.picker_highlight = index;
        self.space_modal.error = None;
        match choice {
            MachineChoice::Local => self.use_space_machine(None, cx),
            MachineChoice::Registered { alias, .. } => self.use_space_machine(Some(alias), cx),
            MachineChoice::Discovered(host) => match self.import_machine(&host) {
                Ok(alias) => {
                    self.rebuild_space_choices(&alias);
                    self.use_space_machine(Some(alias), cx);
                }
                Err(err) => self.space_modal.error = Some(err),
            },
            MachineChoice::Add => {
                self.space_modal.add_form = Some(AddMachineForm::default());
                self.space_modal.add_error = None;
                self.space_modal.focus = SpaceModalField::AddHost;
                self.space_modal.select_all = false;
            }
        }
    }

    fn use_space_machine(&mut self, alias: Option<String>, cx: &mut Context<Self>) {
        let home = match alias {
            None => self.machines.env.local_home.clone(),
            Some(_) => None,
        };
        let modal = &mut self.space_modal;
        modal.add_form = None;
        modal.add_error = None;
        modal.machine = alias.clone().unwrap_or_default();
        modal.default_cwd.clear();
        modal.select_all = false;
        modal.focus = SpaceModalField::Cwd;
        modal.cancel_listing();
        modal.folder.reset(home);
        self.space_modal.recent = self.recent_space_folders(alias.as_deref());
        if let Some(alias) = alias {
            let ready = self
                .machines
                .states
                .get(&alias)
                .is_some_and(MachineState::is_ready);
            if !ready {
                self.check_machine(&alias, cx);
            }
        }
        self.refresh_space_folder_listing(cx);
    }

    pub(in crate::ui) fn on_space_machine_reachable(
        &mut self,
        alias: &str,
        cx: &mut Context<Self>,
    ) {
        if self.space_modal.open && self.space_modal.machine.eq_ignore_ascii_case(alias) {
            self.refresh_space_folder_listing(cx);
        }
    }

    pub(super) fn submit_space_add_machine(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.space_modal.add_form.clone() else {
            return;
        };
        match self.add_machine(&form) {
            Ok(alias) => {
                self.rebuild_space_choices(&alias);
                self.use_space_machine(Some(alias), cx);
            }
            Err(err) => self.space_modal.add_error = Some(err),
        }
    }

    pub(super) fn cancel_space_add_machine(&mut self) {
        self.space_modal.add_form = None;
        self.space_modal.add_error = None;
        self.space_modal.focus = SpaceModalField::Machine;
    }

    fn recent_space_folders(&self, machine: Option<&str>) -> Vec<String> {
        let wanted = machine.unwrap_or("");
        let mut folders: Vec<String> = self
            .state
            .layout
            .spaces
            .iter()
            .filter(|space| {
                space
                    .machine
                    .as_deref()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(wanted)
            })
            .filter_map(|space| space.default_cwd.clone())
            .collect();
        if machine.is_none() {
            folders.extend(self.state.focused_session_cwd());
        }
        let mut unique: Vec<String> = Vec::new();
        for folder in folders {
            if !unique.contains(&folder) {
                unique.push(folder);
            }
        }
        unique.truncate(RECENT_LIMIT);
        unique
    }

    pub(super) fn space_choice_color(&self, choice: &MachineChoice) -> u32 {
        let chrome = self.workspace_chrome();
        match choice {
            MachineChoice::Local => chrome.accent_emerald,
            MachineChoice::Registered { alias, .. } => match self.machines.states.get(alias) {
                Some(state) => tone_color(chrome, state.tone()),
                None => match self.remote.status(alias) {
                    Some(status) => link_color(chrome, Some(status)),
                    None => chrome.text_muted,
                },
            },
            MachineChoice::Discovered(_) | MachineChoice::Add => chrome.text_muted,
        }
    }

    fn render_space_choice_row(
        &self,
        index: usize,
        choice: &MachineChoice,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chrome = self.workspace_chrome();
        let selected = self.space_modal.picker_highlight == index;
        let id = format!("space-machine-{index}");
        let row = div()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.clone()
            })
            .h(px(28.0))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded_sm()
            .cursor_pointer()
            .text_xs()
            .when(selected, |row| row.bg(rgb(chrome.bg_active)))
            .hover(move |row| row.bg(rgb(chrome.bg_hover)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_space_machine(index, cx);
                cx.notify();
            }))
            .when(!matches!(choice, MachineChoice::Add), |row| {
                row.child(link_dot(self.space_choice_color(choice)))
            })
            .child(choice_text(chrome, choice));
        with_hit_target(row, id).into_any_element()
    }

    pub(super) fn render_space_machine_list(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let rows: Vec<AnyElement> = self
            .space_modal
            .choices
            .iter()
            .enumerate()
            .map(|(index, choice)| self.render_space_choice_row(index, choice, cx))
            .collect();
        div()
            .id("space-machine-list")
            .max_h(px(180.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p_1()
            .rounded_md()
            .bg(rgb(chrome.bg_input))
            .border_1()
            .border_color(rgb(chrome.border))
            .children(rows)
    }
}
