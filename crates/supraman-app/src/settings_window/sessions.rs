//! The settings window's Sessions page: elevation and the reopened tabs, `[sessions]`.

use gpui::{AnyElement, Context, SharedString, div, prelude::*};
use supraman_ui::patterns::settings_page::row;
use theme::ActiveTheme as _;

use super::SettingsView;

impl SettingsView {
    pub(super) fn render_sessions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let admin = self.settings.sessions.run_as_admin;
        let toggle = self.control("settings-run-as-admin", if admin { "On" } else { "Off" }, move |this, _, cx| this.change(move |s| s.sessions.run_as_admin = !admin, cx), cx);
        let now = self.elevated.map(|elevated| {
            let now: SharedString =
                if elevated { "Supraman runs as administrator now.".into() } else { "Supraman runs unelevated now.".into() };
            div().text_xs().text_color(cx.theme().colors().text_muted).child(now).into_any_element()
        });
        let reopen = self.settings.sessions.reopen_tabs;
        let reopen_toggle = self.control("settings-reopen-tabs", if reopen { "On" } else { "Off" }, move |this, _, cx| this.change(move |s| s.sessions.reopen_tabs = !reopen, cx), cx);
        let on_click = self.settings.sessions.resume_tabs_on_click;
        let resume_toggle = self.control("settings-resume-tabs-on-click", if on_click { "On a click" } else { "At once" }, move |this, _, cx| this.change(move |s| s.sessions.resume_tabs_on_click = !on_click, cx), cx);
        vec![
            row(
                "Run Supraman as administrator",
                "Turn this on when your terminals run as administrator: the claude background service they \
                 start then refuses an unelevated Supraman, and its sessions cannot launch or resume. Each \
                 start asks Windows (UAC) once. Takes effect the next time Supraman starts.",
                toggle.into_any_element(),
                now,
                cx,
            ),
            row(
                "Reopen last tabs on start",
                "Supraman keeps the open tabs, in their order, and reopens them when it starts again: shells in their folder, attached background sessions attached again while they run (a stopped one waits for Resume; nothing is restarted unasked), Work tabs, and claude tabs resumed with a fresh Workman token. A tab whose folder or session is gone is left out with one notice.",
                reopen_toggle.into_any_element(),
                None,
                cx,
            ),
            row(
                "Resume reopened claude tabs",
                "At once: each claude tab of the last run resumes its conversation when Supraman starts. On a click: it opens with a Resume button and nothing runs until you click it.",
                resume_toggle.into_any_element(),
                None,
                cx,
            ),
        ]
    }
}
