use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, Image, ImageFormat, MouseButton,
    SharedString, Stateful, div, img, prelude::*, pulsating_between, px, rgb, rgba,
};

use super::radar_model::{self, RadarAgent, RadarSnapshot, RadarState, RadarSummary, RadarTeam};
use super::team_workspace::{TextTooltip, ellipsis, status_dot};
use super::{ThemePalette, WellsAppView, brand, space_scope, team_model, with_hit_target};
use crate::layout_profiles::{DockSlot, PANEL_RADAR};
use crate::state::format_wait_duration;

pub(super) static RADAR_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../../../assets/ui/radar.svg").to_vec(),
    ))
});

const PULSE_MS: u64 = 1_800;
const PULSE_FPS: f32 = 12.0;

pub(super) fn state_color(chrome: ThemePalette, state: RadarState) -> u32 {
    match state {
        RadarState::NeedsYou => chrome.accent_amber,
        RadarState::Error => chrome.accent_red,
        RadarState::Done => chrome.accent_emerald,
        RadarState::Working => super::COLOR_ACCENT_SKY,
        RadarState::Idle => chrome.text_secondary,
        RadarState::Exited => chrome.text_muted,
    }
}

fn tint(color: u32, alpha: u8) -> gpui::Rgba {
    rgba((color << 8) | u32::from(alpha))
}

pub(super) fn attention_glow(chrome: ThemePalette, id: String, color: u32) -> Div {
    let ring = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded_full()
        .bg(tint(chrome.accent_attention, 0x88))
        .with_animation(
            SharedString::from(id),
            Animation::new(Duration::from_millis(PULSE_MS))
                .repeat_synced()
                .with_easing(pulsating_between(0.25, 1.0))
                .with_max_fps(PULSE_FPS),
            |ring, delta| ring.opacity(delta),
        );
    div()
        .relative()
        .flex_none()
        .size(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .child(ring)
        .child(
            div()
                .size(px(8.0))
                .rounded_full()
                .border_1()
                .border_color(rgb(chrome.accent_attention))
                .bg(rgb(color)),
        )
}

fn state_marker(chrome: ThemePalette, agent: &RadarAgent, prefix: &str) -> AnyElement {
    let color = state_color(chrome, agent.state);
    if agent.attention {
        let selector = format!("radar-glow-{prefix}-{}", agent.session_id);
        with_hit_target(attention_glow(chrome, selector.clone(), color), selector)
            .into_any_element()
    } else {
        div()
            .flex_none()
            .size(px(14.0))
            .flex()
            .items_center()
            .justify_center()
            .child(status_dot(color))
            .into_any_element()
    }
}

impl WellsAppView {
    fn radar_source_teams(&self) -> Vec<team_model::Team<'_>> {
        let all = team_model::teams(&self.state, &self.native_activity);
        if self.panels.radar_all_spaces {
            return all;
        }
        let space = self.state.layout.active_space();
        if !space.scope().is_local() {
            return Vec::new();
        }
        let mounted: HashSet<String> = space.session_ids().into_iter().collect();
        space_scope::teams_in_space(all, space.default_cwd.as_deref(), &mounted)
    }

    pub(super) fn radar_snapshot(&self) -> RadarSnapshot {
        radar_model::snapshot(&self.radar_source_teams(), &self.state)
    }

    pub(super) fn radar_attention_count(&self) -> usize {
        radar_model::snapshot(
            &team_model::teams(&self.state, &self.native_activity),
            &self.state,
        )
        .teams
        .iter()
        .map(RadarTeam::attention)
        .sum()
    }

    pub(super) fn toggle_radar(&mut self) -> Result<(), String> {
        let docked = self.layouts.profiles.active().docks.dock_of(PANEL_RADAR);
        match docked {
            Some(slot) if !self.dock_open(slot) && slot != DockSlot::Bottom => {
                self.reveal_dock(slot);
                self.panels.collapsed.remove(PANEL_RADAR);
            }
            Some(_) if self.panels.collapsed.contains(PANEL_RADAR) => {
                self.panels.collapsed.remove(PANEL_RADAR);
            }
            Some(_) => {
                self.panels.collapsed.insert(PANEL_RADAR.to_owned());
            }
            None => return self.focus_panel(PANEL_RADAR),
        }
        Ok(())
    }

    pub(super) fn render_radar_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let snapshot = self.radar_snapshot();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .child(self.render_radar_summary(chrome, &snapshot.summary, cx))
            .child(self.render_radar_needs_you(chrome, &snapshot.needs_you, cx));
        let body = if snapshot.teams.is_empty() {
            body.child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child("No agents running in this Space."),
            )
        } else {
            body.children(
                snapshot
                    .teams
                    .iter()
                    .map(|team| self.render_radar_team(chrome, team, cx)),
            )
        };
        with_hit_target(body, "radar-body")
    }

    fn render_radar_scope(&self, chrome: ThemePalette, cx: &mut Context<Self>) -> Stateful<Div> {
        let all = self.panels.radar_all_spaces;
        with_hit_target(
            div()
                .id("radar-scope")
                .flex_none()
                .px_2()
                .py(px(2.0))
                .rounded_md()
                .border_1()
                .border_color(rgb(chrome.border))
                .text_xs()
                .text_color(rgb(chrome.text_secondary))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.panels.radar_all_spaces = !view.panels.radar_all_spaces;
                    cx.notify();
                }))
                .child(if all { "All Spaces" } else { "This Space" }),
            "radar-scope",
        )
    }

    fn render_radar_summary(
        &self,
        chrome: ThemePalette,
        summary: &RadarSummary,
        cx: &mut Context<Self>,
    ) -> Div {
        let headline = format!(
            "{} {} · {} running",
            summary.teams,
            if summary.teams == 1 { "team" } else { "teams" },
            summary.running
        );
        let stats = [
            (
                "needs-you",
                summary.needs_you,
                "need you",
                chrome.accent_amber,
            ),
            ("done", summary.done, "done", chrome.accent_emerald),
            ("errors", summary.errors, "error", chrome.accent_red),
        ];
        with_hit_target(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            ellipsis(headline)
                                .flex_1()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(chrome.text_primary)),
                        )
                        .child(self.render_radar_scope(chrome, cx)),
                )
                .child(div().flex().gap_1p5().children(
                    stats.into_iter().map(|(id, count, label, color)| {
                        stat_tile(chrome, id, count, label, color)
                    }),
                )),
            "radar-summary",
        )
    }

    fn render_radar_needs_you(
        &self,
        chrome: ThemePalette,
        items: &[RadarAgent],
        cx: &mut Context<Self>,
    ) -> Div {
        let title = div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(if items.is_empty() {
                chrome.text_muted
            } else {
                chrome.accent_attention
            }))
            .child("NEEDS YOU");
        let list = div().flex().flex_col().gap_1().child(title);
        if items.is_empty() {
            return list.child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_muted))
                    .child("All quiet. Nobody is waiting on you."),
            );
        }
        let now = wells_core::now_epoch_ms();
        list.children(
            items
                .iter()
                .map(|agent| self.render_needs_you_row(chrome, agent, now, cx)),
        )
    }

    fn render_needs_you_row(
        &self,
        chrome: ThemePalette,
        agent: &RadarAgent,
        now: u64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("radar-needs-{}", agent.session_id);
        let sid = agent.session_id.clone();
        with_hit_target(
            div()
                .id(SharedString::from(selector.clone()))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded_md()
                .bg(tint(chrome.accent_attention, 0x1F))
                .border_1()
                .border_color(tint(chrome.accent_attention, 0x66))
                .cursor_pointer()
                .hover(move |s| s.bg(tint(chrome.accent_attention, 0x33)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.jump_to_session(&sid);
                    cx.notify();
                }))
                .child(state_marker(chrome, agent, "needs"))
                .child(brand::icon(&agent.kind, 16.0))
                .child(needs_you_text(chrome, agent))
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(chrome.text_muted))
                        .child(format_wait_duration(agent.since_ms, now)),
                ),
            selector,
        )
    }

    fn render_radar_team(
        &self,
        chrome: ThemePalette,
        team: &RadarTeam,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = team.id.clone().unwrap_or_else(|| "standalone".to_owned());
        let selector = format!("radar-team-{key}");
        let attention = team.attention();
        let card = div()
            .id(SharedString::from(selector.clone()))
            .flex()
            .flex_col()
            .gap_2()
            .p_2p5()
            .rounded_lg()
            .border_1()
            .border_color(if attention > 0 {
                tint(chrome.accent_attention, 0x99)
            } else {
                rgb(chrome.border)
            })
            .bg(if attention > 0 {
                tint(chrome.accent_attention, 0x14)
            } else {
                rgb(chrome.bg_elevated)
            })
            .child(self.render_radar_team_header(chrome, team, attention))
            .child(
                div().flex().flex_wrap().gap_1().children(
                    team.agents
                        .iter()
                        .map(|agent| self.render_radar_chip(chrome, agent, cx)),
                ),
            );
        with_hit_target(card, selector)
    }

    fn render_radar_team_header(
        &self,
        chrome: ThemePalette,
        team: &RadarTeam,
        attention: usize,
    ) -> Div {
        let counts = team_counts(team);
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                ellipsis(team.name.clone())
                    .flex_1()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if team.id.is_some() {
                        chrome.text_primary
                    } else {
                        chrome.text_secondary
                    })),
            )
            .children(
                counts
                    .into_iter()
                    .map(|(state, count)| count_badge(chrome, state, count)),
            )
            .when(attention > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .rounded_full()
                        .bg(rgb(chrome.accent_attention))
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(chrome.bg_canvas))
                        .child(attention.to_string()),
                )
            })
    }

    fn render_radar_chip(
        &self,
        chrome: ThemePalette,
        agent: &RadarAgent,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = format!("radar-agent-{}", agent.session_id);
        let sid = agent.session_id.clone();
        let tip: SharedString = format!("{} · {}", agent.name, agent.state.label()).into();
        let short: String = agent.name.chars().take(18).collect();
        with_hit_target(
            div()
                .id(SharedString::from(selector.clone()))
                .flex()
                .items_center()
                .gap_1()
                .max_w_full()
                .pl_1()
                .pr_2()
                .py(px(2.0))
                .rounded_full()
                .border_1()
                .border_color(if agent.attention {
                    rgb(chrome.accent_attention)
                } else {
                    rgb(chrome.border)
                })
                .when(agent.attention, |chip| {
                    chip.bg(tint(chrome.accent_attention, 0x24))
                })
                .text_xs()
                .text_color(rgb(if agent.state == RadarState::Exited {
                    chrome.text_muted
                } else {
                    chrome.text_secondary
                }))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    view.jump_to_session(&sid);
                    cx.notify();
                }))
                .child(state_marker(chrome, agent, "chip"))
                .child(ellipsis(short)),
            selector,
        )
    }

    pub(super) fn render_radar_tool(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let attention = self.radar_attention_count();
        let tip: SharedString = if attention > 0 {
            format!("Radar · {attention} need you · ⌘⌥R").into()
        } else {
            "Radar · ⌘⌥R".into()
        };
        let open = self.panel_visible(PANEL_RADAR) && !self.panels.collapsed.contains(PANEL_RADAR);
        with_hit_target(
            div()
                .id("top-radar")
                .relative()
                .size(px(28.0))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .when(open, |b| b.bg(rgb(chrome.bg_active)))
                .hover(move |s| s.bg(rgb(chrome.bg_hover)))
                .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_handle.focus(window, cx);
                    if let Err(err) = view.toggle_radar() {
                        view.state.status_banner = Some(err);
                    }
                    cx.notify();
                }))
                .child(img(RADAR_ICON.clone()).size(px(16.0)))
                .when(attention > 0, |b| {
                    b.child(
                        div()
                            .absolute()
                            .top(px(3.0))
                            .right(px(3.0))
                            .size(px(7.0))
                            .rounded_full()
                            .bg(rgb(chrome.accent_attention)),
                    )
                }),
            "top-radar",
        )
    }
}

fn needs_you_text(chrome: ThemePalette, agent: &RadarAgent) -> Div {
    let detail = agent
        .reason
        .clone()
        .unwrap_or_else(|| agent.state.label().to_owned());
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .child(
            ellipsis(agent.name.clone())
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(chrome.text_primary)),
        )
        .child(
            ellipsis(format!("{} · {detail}", agent.team))
                .text_xs()
                .text_color(rgb(chrome.text_secondary)),
        )
}

fn team_counts(team: &RadarTeam) -> Vec<(RadarState, usize)> {
    [
        RadarState::NeedsYou,
        RadarState::Error,
        RadarState::Done,
        RadarState::Working,
        RadarState::Idle,
    ]
    .into_iter()
    .map(|state| (state, team.count(state)))
    .filter(|(_, count)| *count > 0)
    .take(3)
    .collect()
}

fn count_badge(chrome: ThemePalette, state: RadarState, count: usize) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .text_xs()
        .text_color(rgb(chrome.text_secondary))
        .child(status_dot(state_color(chrome, state)))
        .child(count.to_string())
}

fn stat_tile(chrome: ThemePalette, id: &str, count: usize, label: &str, color: u32) -> Div {
    let active = count > 0;
    with_hit_target(
        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(if active {
                tint(color, 0x66)
            } else {
                rgb(chrome.border_subtle)
            })
            .bg(if active {
                tint(color, 0x14)
            } else {
                rgb(chrome.bg_elevated)
            })
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if active { color } else { chrome.text_muted }))
                    .child(count.to_string()),
            )
            .child(
                ellipsis(label.to_owned())
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary)),
            ),
        format!("radar-stat-{id}"),
    )
}
