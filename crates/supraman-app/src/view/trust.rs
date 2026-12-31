//! Trusting a folder for claude: the one question, asked by a folder row's Trust folder for claude… in the window's
//! dialog and by a [+] tab claude's host refused in that tab ([`page`]), and the one caller of [`supraman_claude::Claude::trust`].

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{AnyElement, Context, Div, Pixels, Point, SharedString, Task, div, prelude::*};
use supraman_claude::Trust;
use supraman_core::paths::folder_name;
use supraman_ui::controls::{button, menu::item};
use supraman_ui::hit::{HitTargets, hit_target};
use supraman_ui::surfaces::dialog::{Button as DialogButton, Panel};
use supraman_ui::text::input::TextView;
use supraman_ui::{themes, tokens};
use theme::ActiveTheme as _;

use super::FleetView;
use super::menu::{MenuAction, MenuItem};

pub(super) mod page;

/// The menu item's key and its question's: `<KEY>-yes`, `-cancel`, `-path` and the dialog's own.
const KEY: &str = "trust-folder";
const ALLOWS: &str = "Its .claude settings, hooks and MCP servers can run.";

/// `state` is `None` while claude is asked.
fn trust_item(folder: &Path, state: Option<Result<Trust, String>>) -> MenuItem {
    let of = |root: &Path| item(KEY, "Trust folder for claude…", MenuAction::TrustFolder(root.to_path_buf()));
    match state {
        None => of(folder).dimmed("Asking claude whether it trusts this folder…"),
        Some(Ok(Trust { root, trusted: false })) => of(&root),
        Some(Ok(Trust { root, trusted: true })) => of(folder).dimmed(format!("claude already trusts {}", root.display())),
        Some(Err(why)) => of(folder).dimmed(format!("Cannot tell whether claude trusts it: {why}")),
    }
}

/// `items` with the trust item under Copy full path.
pub(super) fn with_trust(mut items: Vec<MenuItem>, folder: &Path) -> Vec<MenuItem> {
    let at = items.iter().position(|i| i.key == "copy-path").map_or(items.len(), |at| at + 1);
    items.insert(at, trust_item(folder, None));
    items
}

fn title(root: &Path) -> String {
    format!("Trust {}?", folder_name(root))
}

/// Small and muted, as everything under the question's title.
fn small(cx: &gpui::App) -> Div {
    div().relative().text_size(tokens::text::SMALL).text_color(themes::secondary(cx.theme().colors()))
}

/// `root`'s path, to select and copy, under `key`.
fn path(hits: &HitTargets, key: String, root: &Path, cx: &gpui::App) -> Div {
    small(cx).child(TextView::new(SharedString::from(key.clone()), root.display().to_string())).child(hit_target(hits, key))
}

impl FleetView {
    /// The trust item of the folder menu open at `position`, once claude said where the folder stands.
    pub(super) fn read_trust(&mut self, folder: PathBuf, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (claude, at) = (self.lifecycle.claude.clone(), folder.clone());
        let read = cx.background_executor().spawn(async move { claude.trust_state(&at).map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let state = read.await;
            this.update(cx, |this, cx| {
                let asked = MenuAction::TrustFolder(folder.clone());
                let shown = this.dialogs.menu.as_mut().filter(|m| m.position == position);
                if let Some(slot) = shown.and_then(|m| m.items.iter_mut().find(|i| i.key == KEY && i.action == asked)) {
                    *slot = trust_item(&folder, Some(state));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Has claude trust `root`, which the user confirmed; why not goes to the log.
    fn record_trust(&self, root: &Path, cx: &Context<Self>) -> Task<bool> {
        let (claude, root) = (self.lifecycle.claude.clone(), root.to_path_buf());
        cx.background_executor().spawn(async move { claude.trust(&root).inspect_err(|e| log::warn!("cannot trust {}: {e}", root.display())).is_ok() })
    }

    fn answer_trust(&mut self, yes: bool, cx: &mut Context<Self>) {
        cx.notify();
        let Some(root) = self.dialogs.trust.take().filter(|_| yes) else { return };
        let trust = self.record_trust(&root, cx);
        cx.spawn(async move |this, cx| {
            let trusted = trust.await;
            this.update(cx, |this, cx| match trusted {
                true => this.show_toast(format!("claude trusts {}.", folder_name(&root)), cx),
                false => {
                    let why = format!("Could not record it. Run `claude` in {} and accept the trust prompt.", root.display());
                    this.toast.show_why(why, |v: &mut Self| &mut v.toast, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The menu item's question, over the window.
    pub(super) fn render_trust_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let root = self.dialogs.trust.as_ref()?;
        let body = div().flex().flex_col().gap(tokens::space::L).child(path(&self.hits, format!("{KEY}-path"), root, cx)).child(small(cx).child(ALLOWS));
        let answer = |suffix: &str, words: &'static str, yes: bool| {
            DialogButton::new(format!("{KEY}-{suffix}"), words, button::Tone::Neutral, move |this: &mut Self, _, cx| this.answer_trust(yes, cx))
        };
        let first = SharedString::from(format!("{KEY}-yes"));
        let panel = Panel {
            key: KEY.into(),
            title: Some(title(root).into()),
            body: body.into_any_element(),
            fields: Vec::new(),
            buttons: vec![answer("yes", "Trust", true), answer("cancel", "Cancel", false)],
            first: Some(first.clone()),
            default: Some(first),
            close: None,
            cancel: Rc::new(|this: &mut Self, _, cx| this.answer_trust(false, cx)),
        };
        Some(self.dialogs.dialog.render(&self.hits, panel, cx))
    }
}

#[cfg(test)]
mod tests;
