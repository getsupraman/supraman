//! Open Tabs: a panel above the tree, every tab in strip order with its dock's other panels one level in, a session
//! tab in its session's state.

use gpui::{AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, div, prelude::*, px, rems};
use supraman_ui::clipped::clipped;
use supraman_ui::controls::button::RowKeys;
use supraman_ui::hit::hit_target;
use supraman_ui::icon::Icon;
use supraman_ui::list;
use supraman_ui::patterns::session;
use theme::ActiveTheme as _;

use super::keys::{self, SessionLook, Tints};
use super::{SESSION_LINE, grid, icon_slot, secondary};
use crate::fleet::{self, SessionRow};
use crate::saved_tabs::SavedTab;
use crate::view::{FleetView, Tab, TabKind};

/// Open Tabs' key in the sidebar's `collapsed` set.
pub(in crate::view) const KEY: &str = "open-tabs";

/// One row of Open Tabs: a strip tab (level 0) or another panel of its dock (level 1).
#[derive(Clone)]
pub(in crate::view) struct OpenRow {
    pub id: u64,
    pub level: usize,
    pub label: String,
    pub selected: bool,
    /// The session the tab runs, as the tree shows it, with its look.
    pub session: Option<(SessionRow, SessionLook)>,
}

impl FleetView {
    /// Open Tabs' rows in strip order.
    pub(in crate::view) fn open_tab_rows(&self, cx: &gpui::App) -> Vec<OpenRow> {
        let tints = Tints::of(cx);
        let mut rows = Vec::new();
        for tab in self.header_ids() {
            let active = self.active == Some(tab);
            let focused = self.docks.focused(tab);
            for panel in std::iter::once(tab).chain(self.docks.panels(tab).into_iter().filter(|p| *p != tab)) {
                let Some(t) = self.tab(panel) else { continue };
                let session = self.open_tab_session_id(t).and_then(|sid| self.session_place(&sid)).map(|(_, _, row)| {
                    let look = keys::session_look(&row.health, row.foreign, false, tints);
                    (row, look)
                });
                let level = usize::from(panel != tab);
                let selected = active && (panel == tab || panel == focused);
                rows.push(OpenRow { id: panel, level, label: t.label(), selected, session });
            }
        }
        rows
    }

    /// A restored placeholder's session as its tab will run it: a dock's from its first panel.
    fn open_tab_session_id(&self, tab: &Tab) -> Option<String> {
        let TabKind::Saved(saved) = &tab.kind else { return self.tab_session_id(tab) };
        let saved = match saved {
            SavedTab::Dock { panels, .. } => panels.first()?,
            other => other,
        };
        saved.session().map(|s| s.session_id)
    }

    /// Its rows in a scroll of their own, their content's height recorded by `probe`.
    pub(super) fn render_open_tabs(&self, rows: &[OpenRow], probe: impl IntoElement, cx: &mut Context<Self>) -> AnyElement {
        let content = div().relative().flex().flex_col().flex_none().child(probe).children(rows.iter().map(|row| self.render_open_tab(row, cx)));
        supraman_ui::scroll::area("open-tabs").relative().size_full().flex().flex_col().child(hit_target(&self.hits, "open-tabs-area".into())).child(content).into_any_element()
    }

    fn render_open_tab(&self, row: &OpenRow, cx: &mut Context<Self>) -> AnyElement {
        let id = row.id;
        let hit = format!("open-tab-row-{id}");
        let group = SharedString::from(format!("open-tab-group-{id}"));
        let look = row.session.as_ref().map(|(_, look)| look.clone());
        let chrome = keys::sidebar_chrome(look.as_ref().map_or_else(list::Chrome::new, |l| l.chrome), row.selected, self.sidebar.keys_held);
        let keys = RowKeys { id: format!("open-tab-{id}").into(), group: group.clone(), hit: hit.clone().into() };
        let close = self.hover_icon(format!("open-tab-close-{id}"), Icon::Close, "Close", &group, false, cx).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.close_tab(id, cx);
        }));
        let star = row.session.as_ref().map(|(session, _)| self.session_star(session, group.clone(), format!("open-tab-star-{id}"), cx));
        let line = div()
            .flex()
            .items_center()
            .gap(grid::gap())
            .h(px(SESSION_LINE))
            .child(self.open_tab_lead(row, cx))
            .child(div().flex_1())
            .children(star)
            .child(close);
        let waiting = look.and_then(|l| l.waiting_for).map(|w| {
            clipped(format!("open-tab-waiting-{id}"), w, false)
                .pl(px(grid::LABEL))
                .text_xs()
                .text_color(cx.theme().status().warning)
                .child(hit_target(&self.hits, format!("open-tab-waiting-{id}")))
        });
        let level = row.level;
        list::row(&self.hits, keys, chrome, cx)
            .flex()
            .flex_none()
            .flex_col()
            .pl(grid::indent(level))
            .pr_2()
            .text_sm()
            .child(line)
            .children(waiting)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| match level {
                0 => this.activate_tab(id, cx),
                _ => this.show_panel(id, cx),
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_tab_menu(id, e.position, cx);
                if let Some(menu) = this.dialogs.menu.take() {
                    this.dialogs.menu = Some(menu.anchored(format!("open-tab-row-{id}")));
                }
            }))
            .into_any_element()
    }

    /// A session tab's state dot and word beside its label, else the tab's kind icon and label.
    fn open_tab_lead(&self, row: &OpenRow, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("open-tab-{}", row.id);
        if let Some((session, _)) = &row.session {
            let state = fleet::State::of_row(session);
            let muted = cx.theme().colors().text_muted;
            let mark = if session.foreign { state.mark(cx).in_color(muted) } else { state.mark(cx) };
            let word_color = if session.foreign || !matches!(state, fleet::State::Live(_)) { secondary(cx) } else { mark.color() };
            let word = div().flex_none().whitespace_nowrap().text_xs().text_color(word_color).child(SharedString::from(state.word()));
            return session::lead(&key, mark, &row.label, Some(word.into_any_element())).slot(px(grid::ICON)).gap(grid::gap()).into_any_element();
        }
        let color = secondary(cx);
        let icon = match self.tab(row.id).map(|t| (&t.kind, t)) {
            Some((TabKind::Work(_), _)) => crate::brand::workman(rems(1.), color).into_any_element(),
            Some((_, tab)) => crate::view::dock::panel_icon(tab).slotted(grid::ICON, color).into_any_element(),
            None => Icon::Terminal.slotted(grid::ICON, color).into_any_element(),
        };
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(grid::gap())
            .child(icon_slot(&self.hits, &key, Some(icon)))
            .child(clipped(format!("{key}-name"), row.label.clone(), false).min_w_0())
            .into_any_element()
    }
}

#[cfg(feature = "selftest")]
impl FleetView {
    /// A shell tab showing claude's `session_id`, with no terminal: the shots' session tab.
    pub fn shot_session_tab(&mut self, title: String, session_id: &str, cx: &mut Context<Self>) -> u64 {
        let id = self.push_tab(title, TabKind::Shell, None, cx);
        if let Some(tab) = self.tab_mut(id) {
            tab.claude = Some(session_id.to_string());
        }
        id
    }
}

#[cfg(test)]
mod tests;
