//! Trust folder for claude…: a folder row's menu item and the notice of a [+] tab claude's host refused over trust, both
//! asking the one question before claude records it ([`supraman_claude::Claude::trust`]).

use std::path::{Path, PathBuf};

use gpui::{AnyElement, ClickEvent, Context, Pixels, Point, SharedString, div, prelude::*};
use supraman_claude::Trust;
use supraman_core::paths::{folder_name, path_key};
use supraman_ui::controls::{button, menu::item};
use supraman_ui::icon::Icon;
use supraman_ui::surfaces::banner;
use supraman_ui::tokens;
use theme::ActiveTheme as _;

use super::FleetView;
use super::left::glyph_button;
use super::menu::{Confirm, Confirmed, MenuAction, MenuItem};

const KEY: &str = "trust-folder";

/// The folders whose [+] tabs claude's host refused over trust, each with whether it was trusted since.
#[derive(Debug, Default)]
pub struct Untrusted(Vec<(PathBuf, bool)>);

impl Untrusted {
    fn refused(&mut self, root: PathBuf) {
        self.dismiss(&root);
        self.0.push((root, false));
    }

    fn trusted(&mut self, root: &Path) {
        self.0.iter_mut().filter(|(r, _)| path_key(r) == path_key(root)).for_each(|(_, trusted)| *trusted = true);
    }

    fn dismiss(&mut self, root: &Path) {
        self.0.retain(|(r, _)| path_key(r) != path_key(root));
    }
}

fn notice_words(root: &Path, trusted: bool) -> String {
    let root = root.display();
    match trusted {
        true => format!("claude trusts {root}: the next [+] tab there starts in claude's background host."),
        false => format!("claude does not trust {root} yet, so its background host did not take the [+] tab: it runs in its tab and ends with Supraman."),
    }
}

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

fn question(root: &Path) -> Confirm {
    Confirm::ask(
        format!(
            "Let claude trust {}? Its .claude settings, hooks and MCP servers can then run on this computer without asking, for its sub folders and worktrees too. Trust it only if you know what it holds.",
            root.display()
        ),
        "Trust Folder",
        Confirmed::TrustFolder(root.to_path_buf()),
    )
    .titled("Trust folder for claude")
}

fn by_hand(root: &Path, why: &str) -> String {
    let root = root.display();
    format!("Cannot trust {root}: {why}. To trust it by hand, run `claude` in {root} and accept the trust prompt.")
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

    pub(super) fn ask_trust(&mut self, root: &Path) {
        self.dialogs.confirm = Some(question(root));
    }

    /// The question was answered with Trust Folder.
    pub(super) fn trust_folder(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let (claude, at) = (self.lifecycle.claude.clone(), root.clone());
        let trust = cx.background_executor().spawn(async move { claude.trust(&at).map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let done = trust.await;
            this.update(cx, |this, cx| {
                match done {
                    Ok(()) => {
                        this.lifecycle.untrusted.update(cx, |u, _| u.trusted(&root));
                        this.show_toast(format!("claude trusts {}.", folder_name(&root)), cx);
                    }
                    Err(why) => {
                        this.action_error = Some(by_hand(&root, &why));
                        this.toast.show_why(format!("Cannot trust {}: the notice says how to do it by hand", folder_name(&root)), |v: &mut Self| &mut v.toast, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// claude's host did not take the [+] session in `cwd`: why, as a notice.
    pub(super) fn host_refused(&mut self, refused: crate::hosted::Refused, cwd: &Path, cx: &mut Context<Self>) {
        match refused.untrusted {
            Some(root) => self.lifecycle.untrusted.update(cx, |u, _| u.refused(root)),
            None => self.hand_notices.push(format!(
                "claude's background host did not take the session in {} ({}): it runs in its tab and ends with Supraman",
                cwd.display(),
                refused.why
            )),
        }
        cx.notify();
    }

    pub(super) fn render_trust_notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let folders = self.lifecycle.untrusted.read(cx).0.clone();
        folders.into_iter().enumerate().map(|(ix, (root, trusted))| self.render_trust_notice(ix, root, trusted, cx)).collect()
    }

    fn render_trust_notice(&self, ix: usize, root: PathBuf, trusted: bool, cx: &mut Context<Self>) -> AnyElement {
        let status = cx.theme().status();
        let color = if trusted { status.success } else { status.warning };
        let words = SharedString::from(notice_words(&root, trusted));
        let gone = root.clone();
        let dismiss = glyph_button(&self.hits, format!("trust-dismiss-{ix}"), Icon::Close, "Dismiss", cx).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.lifecycle.untrusted.update(cx, |u, _| u.dismiss(&gone));
            cx.notify();
        }));
        let trust = button::Button::new(&self.hits, format!("trust-notice-{ix}")).label("Trust folder…").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.ask_trust(&root);
            cx.notify();
        }));
        banner::tinted(color)
            .mx_3()
            .my_2()
            .child(banner::dismissable(words, dismiss))
            .when(!trusted, |d| d.child(div().flex().pt(tokens::space::M).child(trust)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
