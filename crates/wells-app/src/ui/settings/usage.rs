use gpui::{AnyElement, Context, Div, div, prelude::*, px};
use wells_core::quota::fetch::{FETCHABLE, disclosure};
use wells_core::quota::{QuotaProvider, format_age, resolve};

use super::super::WellsAppView;
use super::widgets::{group, info_line, row, short_path, status_text, switch};
use crate::theme::ThemePalette;

fn local_description(provider: QuotaProvider) -> &'static str {
    match provider {
        QuotaProvider::Claude => {
            "Rate limits Claude Code reports to its status line in sessions Wells launches."
        }
        QuotaProvider::Codex => "The newest Codex session log.",
        QuotaProvider::Antigravity => "Antigravity CLI logs; they only show when a limit was hit.",
        QuotaProvider::Grok => "The Grok CLI log's billing record.",
        QuotaProvider::Gemini | QuotaProvider::Cursor => {
            "Nothing on this Mac. Turn on the check below to see it."
        }
    }
}

impl WellsAppView {
    pub(super) fn render_usage_page(
        &self,
        p: ThemePalette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut page = vec![
            info_line(
                p,
                "settings-usage-privacy",
                p.text_secondary,
                "Wells reads these files at most once a minute. No login is read and nothing is sent unless you turn on a check below.",
            )
            .into_any_element(),
        ];
        if let Some(notice) = &self.quota.notice {
            page.push(
                info_line(p, "settings-usage-notice", p.accent_amber, notice.clone())
                    .into_any_element(),
            );
        }
        page.push(group(p, "On this Mac", self.usage_local_rows(p)).into_any_element());
        page.push(group(p, "Show in sidebar", self.usage_sidebar_rows(p, cx)).into_any_element());
        page.push(
            group(
                p,
                "Ask the provider (not a public API)",
                self.usage_fetch_rows(p, cx),
            )
            .into_any_element(),
        );
        page
    }

    fn usage_local_status(&self, p: ThemePalette, provider: QuotaProvider) -> (u32, String) {
        let now = self.quota.now();
        match self.quota.snapshots.get(&provider) {
            Some(snapshot) => {
                let resolved = resolve(snapshot, now);
                let color = if resolved.stale {
                    p.text_muted
                } else {
                    p.accent_emerald
                };
                (color, format!("Updated {}", format_age(resolved.age_secs)))
            }
            None if self.quota.installed.contains(&provider) => {
                (p.text_muted, "No data yet".to_owned())
            }
            None => (p.text_muted, "Not found".to_owned()),
        }
    }

    fn usage_local_rows(&self, p: ThemePalette) -> Vec<AnyElement> {
        QuotaProvider::ALL
            .into_iter()
            .map(|provider| {
                let source = self
                    .quota
                    .env
                    .as_ref()
                    .and_then(|env| env.sources.local_source(provider));
                let mut description = local_description(provider).to_owned();
                if let Some(path) = source {
                    description.push_str(&format!(" · {}", short_path(&path)));
                }
                let (color, status) = self.usage_local_status(p, provider);
                let id = format!("settings-usage-local-{}", provider.id());
                row(
                    p,
                    provider.label(),
                    description,
                    super::super::with_hit_target(status_text(color, status), id),
                )
                .into_any_element()
            })
            .collect()
    }

    fn usage_sidebar_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        QuotaProvider::ALL
            .into_iter()
            .map(|provider| {
                let on = self.quota.settings.shows_in_sidebar(provider);
                let toggle = switch(p, format!("settings-usage-sidebar-{}", provider.id()), on)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_usage_sidebar(provider, !on);
                        cx.notify();
                    }));
                row(
                    p,
                    provider.label(),
                    "Listed in the sidebar's usage table once Wells has numbers for it.",
                    toggle,
                )
                .into_any_element()
            })
            .collect()
    }

    fn usage_fetch_status(&self, p: ThemePalette, provider: QuotaProvider) -> Option<Div> {
        if !self.quota.settings.fetch.is_enabled(provider) {
            return None;
        }
        let now = self.quota.now();
        let (color, text) = match (
            self.quota.fetch_errors.get(&provider),
            self.quota.fetch_checked.get(&provider),
        ) {
            (Some(error), _) => (p.accent_amber, error.clone()),
            (None, Some(at)) => (p.text_muted, format!("Checked {}", format_age(now - at))),
            (None, None) => (
                p.text_muted,
                "Checks when local data is missing or old".to_owned(),
            ),
        };
        Some(div().max_w(px(180.0)).child(status_text(color, text)))
    }

    fn usage_fetch_rows(&self, p: ThemePalette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        FETCHABLE
            .into_iter()
            .filter_map(|provider| {
                let info = disclosure(provider)?;
                let on = self.quota.settings.fetch.is_enabled(provider);
                let description = format!(
                    "Reads {}. Contacts {}. This API is not public and may change or stop working.",
                    info.credential, info.contacts
                );
                let toggle = switch(p, format!("settings-usage-fetch-{}", provider.id()), on)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_usage_fetch(provider, !on);
                        cx.notify();
                    }));
                let control = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(self.usage_fetch_status(p, provider))
                    .child(toggle);
                Some(
                    row(
                        p,
                        format!("Ask {} for usage", provider.label()),
                        description,
                        control,
                    )
                    .into_any_element(),
                )
            })
            .collect()
    }
}
