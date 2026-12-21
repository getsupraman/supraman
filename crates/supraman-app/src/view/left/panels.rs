//! The sidebar's panels: Inbox, Open Tabs and Folders in one `split::Stack`, each under a kit header that folds it,
//! their borders dragging height between them; heights and folds kept in `[window]` (`left_panels`, `left_folded`).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AnyElement, ClickEvent, Context, MouseDownEvent, Pixels, SharedString, div, prelude::*, px};
use supraman_core::store::Newest;
use supraman_core::{Settings, WindowSettings};
use supraman_ui::hit::hit_target;
use supraman_ui::split::{Fit, HeaderLook, Pane, SectionHeader, Stack, StackState};
use theme::ActiveTheme as _;

use super::{TOP_ROW, open_tabs, secondary, work_key};
use crate::fleet;
use crate::view::FleetView;

/// The stack's element id; its borders paint under `left-panels-divider-<n>`.
const STACK: &str = "left-panels";
/// A panel's header, a top-level row's height.
const HEADER: Pixels = px(TOP_ROW);
/// An open panel's least height in headers, its own included, unless its content is shorter.
const PANEL_MIN: f32 = 3.;
/// The Folders panel's least height in headers: its own, the search box and a few rows.
pub(super) const FOLDERS_MIN: f32 = 6.;
/// The shares of a layout never dragged: Folders three to the Inbox's and Open Tabs' one each.
const SHARES: [f32; 3] = [1., 1., 3.];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum Panel {
    Inbox,
    OpenTabs,
    Folders,
}

impl Panel {
    pub const ALL: [Panel; 3] = [Panel::Inbox, Panel::OpenTabs, Panel::Folders];

    fn at(self) -> usize {
        self as usize
    }

    /// Its name in `[window] left_folded`.
    fn name(self) -> &'static str {
        match self {
            Panel::Inbox => "inbox",
            Panel::OpenTabs => "open_tabs",
            Panel::Folders => "folders",
        }
    }

    /// Its header's key: element id, hover group and hit key.
    pub fn key(self) -> &'static str {
        match self {
            Panel::Inbox => "inbox-row",
            Panel::OpenTabs => "open-tabs-row",
            Panel::Folders => "folders-row",
        }
    }
}

/// The panels' heights by [`Panel`] (zero an even share; `None` until dragged, [`SHARES`]), the Inbox's and Folders' folds (Open Tabs' is the sidebar's
/// `collapsed` [`open_tabs::KEY`], which Collapse all folds), the content heights the capped panels last painted, and
/// the newest layout on its way to `settings.toml`.
#[derive(Default)]
pub struct LeftPanels {
    heights: Option<[Pixels; 3]>,
    folded: [bool; 3],
    stack: StackState,
    content: [Rc<Cell<Option<Pixels>>>; 3],
    saves: Arc<Newest<(Option<Vec<u32>>, Option<Vec<String>>)>>,
    touched: bool,
}

impl LeftPanels {
    /// The layout `settings.toml` keeps, unless the user changed it before the file was read.
    pub(in crate::view) fn restore(&mut self, window: &WindowSettings, collapsed: &mut std::collections::HashSet<String>) {
        if self.touched {
            return;
        }
        self.heights = window.left_panels.as_ref().map(|saved| std::array::from_fn(|i| px(saved.get(i).copied().unwrap_or(0) as f32)));
        let folded = window.left_folded.clone().unwrap_or_default();
        for panel in Panel::ALL {
            let fold = folded.iter().any(|name| name == panel.name());
            match panel {
                Panel::OpenTabs if fold => drop(collapsed.insert(open_tabs::KEY.to_string())),
                Panel::OpenTabs => drop(collapsed.remove(open_tabs::KEY)),
                _ => self.folded[panel.at()] = fold,
            }
        }
    }

    /// The `[window]` keys of this layout: none while never dragged or nothing is folded.
    fn saved(&self, collapsed: &std::collections::HashSet<String>) -> (Option<Vec<u32>>, Option<Vec<String>>) {
        let heights = self.heights.map(|heights| heights.iter().map(|h| f32::from(*h).round().max(0.) as u32).collect());
        let folded: Vec<String> = Panel::ALL.into_iter().filter(|p| self.is_folded(*p, collapsed)).map(|p| p.name().to_string()).collect();
        (heights, (!folded.is_empty()).then_some(folded))
    }

    pub(in crate::view) fn is_folded(&self, panel: Panel, collapsed: &std::collections::HashSet<String>) -> bool {
        match panel {
            Panel::OpenTabs => collapsed.contains(open_tabs::KEY),
            _ => self.folded[panel.at()],
        }
    }

    /// Each panel's height as the stack weighs it.
    fn weights(&self) -> [Pixels; 3] {
        self.heights.unwrap_or(SHARES.map(|share| HEADER * share))
    }

    /// A capped panel's whole height: its header and the content it last painted, `None` until painted.
    fn fit(&self, panel: Panel) -> Option<Pixels> {
        self.content[panel.at()].get().map(|content| HEADER + supraman_ui::tokens::stroke::HAIRLINE + content)
    }

    /// Records the painted height of `panel`'s content, re-rendering `view` when it changed.
    fn probe(&self, panel: Panel, view: gpui::EntityId) -> impl IntoElement + use<> {
        let cell = self.content[panel.at()].clone();
        supraman_ui::measure::probe(Some(view), move |size| cell.replace(Some(size.height)) != Some(size.height))
    }
}

/// A shown panel: its header, its body while open, and its bounds.
struct Shown {
    panel: Panel,
    header: AnyElement,
    body: Option<AnyElement>,
    fit: Fit,
}

impl FleetView {
    /// Inbox while it holds a card, Open Tabs while a tab is open, then Folders, stacked.
    pub(super) fn render_panels(&mut self, tree: &Rc<fleet::Tree>, cx: &mut Context<Self>) -> AnyElement {
        let shown: Vec<Shown> = [self.inbox_panel(cx), self.open_tabs_panel(cx), Some(self.folders_panel(tree, cx))].into_iter().flatten().collect();
        let panels = self.sidebar.panels.read(cx);
        let heights = panels.weights();
        let stack_state = panels.stack.clone();
        let order: Vec<Panel> = shown.iter().map(|s| s.panel).collect();
        let panes = shown.into_iter().map(|s| (Pane { header: s.header, body: s.body, height: heights[s.panel.at()] }, s.fit)).collect();
        let stack = Stack { id: STACK.into(), min: HEADER * PANEL_MIN };
        stack
            .render_fitted(&stack_state, panes, &self.hits, move |this: &mut Self, heights, cx| this.resize_panels(&order, &heights, cx), |this: &mut Self, cx| this.save_left_panels(cx), cx)
            .flex_1()
            .min_h_0()
            .into_any_element()
    }

    fn resize_panels(&mut self, order: &[Panel], heights: &[Pixels], cx: &mut Context<Self>) {
        self.sidebar.panels.update(cx, |panels, _| {
            let kept = panels.heights.get_or_insert([Pixels::ZERO; 3]);
            for (panel, height) in order.iter().zip(heights) {
                kept[panel.at()] = *height;
            }
            panels.touched = true;
        });
        cx.notify();
    }

    pub(in crate::view) fn toggle_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        match panel {
            Panel::OpenTabs => self.toggle(open_tabs::KEY.to_string(), cx),
            _ => self.sidebar.panels.update(cx, |panels, _| panels.folded[panel.at()] ^= true),
        }
        self.sidebar.panels.update(cx, |panels, _| panels.touched = true);
        self.save_left_panels(cx);
        cx.notify();
    }

    /// Opens Folders when it is folded, so what the search box or a reveal shows is in view.
    pub(in crate::view) fn open_folders(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.panels.read(cx).folded[Panel::Folders.at()] {
            self.toggle_panel(Panel::Folders, cx);
        }
    }

    /// Writes the panels' heights and folds to `[window]` off the UI thread, the newest layout last.
    pub(in crate::view) fn save_left_panels(&mut self, cx: &mut Context<Self>) {
        let Some(home) = self.home.clone() else { return };
        let panels = self.sidebar.panels.read(cx);
        let saves = panels.saves.clone();
        saves.put(panels.saved(&self.sidebar.collapsed));
        cx.spawn(async move |this, cx| {
            let write = move |(heights, folded): (Option<Vec<u32>>, Option<Vec<String>>)| {
                Settings::update(&home, |s| {
                    s.window.left_panels = heights;
                    s.window.left_folded = folded;
                })
                .map(drop)
            };
            let saved = cx.background_executor().spawn(async move { saves.write(write) }).await;
            let Err(e) = saved else { return };
            this.update(cx, |this, cx| {
                this.action_error = Some(format!("Cannot save the sidebar's panels: {e}"));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn header(&self, panel: Panel, title: &'static str, open: bool, count: impl Into<SharedString>, cx: &mut Context<Self>) -> SectionHeader {
        SectionHeader::new(&self.hits, panel.key(), title)
            .open(open)
            .look(HeaderLook::Title)
            .count(count)
            .height(HEADER)
            .on_toggle(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_panel(panel, cx)))
    }

    /// A panel capped at its content: whether it is open, the probe its content carries, and its bounds.
    fn capped(&self, panel: Panel, cx: &Context<Self>) -> (bool, impl IntoElement + use<>, Fit) {
        let panels = self.sidebar.panels.read(cx);
        (!panels.is_folded(panel, &self.sidebar.collapsed), panels.probe(panel, cx.entity_id()), Fit { min: None, fit: panels.fit(panel) })
    }

    fn inbox_panel(&self, cx: &mut Context<Self>) -> Option<Shown> {
        let all_work = self.work_inbox.read(cx).rows();
        let total = all_work.len();
        let work_rows: Vec<_> = all_work.into_iter().filter(|r| self.shown_now(&work_key(r))).collect();
        let scheduled = self.render_schedule_inbox(cx);
        if work_rows.is_empty() && scheduled.is_empty() {
            return None;
        }
        let waiting = total - work_rows.len();
        let total = total + scheduled.len();
        let (scroll, flashing) = {
            let w = self.work_inbox.read(cx);
            (w.scroll.clone(), w.flashing())
        };
        let (open, probe, fit) = self.capped(Panel::Inbox, cx);
        let open = open || flashing;
        let header = self.header(Panel::Inbox, "Inbox", open, total.to_string(), cx).into_any_element();
        let body = open.then(|| {
            let colors = cx.theme().colors().clone();
            let (work_needs, housekeeping) = self.render_work_cards(&work_rows, cx);
            let note = (waiting > 0).then(|| div().text_xs().text_color(secondary(cx)).child(SharedString::from(format!("{waiting} new, shown when the pointer leaves"))));
            let content = div().relative().flex().flex_col().flex_none().gap_1().px_3().py_2().child(probe).children(note).children(work_needs).children(scheduled).children(housekeeping);
            supraman_ui::scroll::area("inbox")
                .track(&scroll)
                .relative()
                .size_full()
                .when(flashing, |d| d.bg(colors.element_selected))
                .child(hit_target(&self.hits, if flashing { "inbox-area=flash".into() } else { "inbox-area".into() }))
                .flex()
                .flex_col()
                .child(content)
                .into_any_element()
        });
        Some(Shown { panel: Panel::Inbox, header, body, fit })
    }

    fn open_tabs_panel(&self, cx: &mut Context<Self>) -> Option<Shown> {
        let rows = self.open_tab_rows(cx);
        if rows.is_empty() {
            return None;
        }
        let (open, probe, fit) = self.capped(Panel::OpenTabs, cx);
        let header = self.header(Panel::OpenTabs, "Open Tabs", open, self.header_ids().len().to_string(), cx).into_any_element();
        let body = open.then(|| self.render_open_tabs(&rows, probe, cx));
        Some(Shown { panel: Panel::OpenTabs, header, body, fit })
    }

    /// The tree under the search box that filters it; a right-click on its header opens the Add menu.
    fn folders_panel(&mut self, tree: &Rc<fleet::Tree>, cx: &mut Context<Self>) -> Shown {
        let open = !self.sidebar.panels.read(cx).is_folded(Panel::Folders, &self.sidebar.collapsed);
        let count = tree.entries.iter().map(|e| e.folders.iter().filter(|f| f.pos.is_some()).count()).sum::<usize>();
        let header = self
            .header(Panel::Folders, "Folders", open, count.to_string(), cx)
            .on_menu(cx.listener(|this, e: &MouseDownEvent, _, cx| this.show_add_menu(e.position, cx)))
            .into_any_element();
        let body = open.then(|| div().flex().flex_col().size_full().min_h_0().child(self.render_search_box(cx)).child(self.left_body(tree, cx)).into_any_element());
        Shown { panel: Panel::Folders, header, body, fit: Fit { min: Some(HEADER * FOLDERS_MIN), fit: None } }
    }
}

#[cfg(test)]
mod tests;
