//! The question a [+] tab shows in its claude's place while claude does not trust its folder: a state of the tab, which
//! keeps its title, folder and session, so the claude started once it is trusted is the one the tab was opened for.

use std::path::PathBuf;

use gpui::{AnyElement, Context, FocusHandle, FontWeight, Window, div, prelude::*};
use supraman_core::paths::path_key;
use supraman_ui::controls::button::{Button, Fill, Size};
use supraman_ui::focus;
use supraman_ui::focus_order::FocusOrder;
use supraman_ui::hit::{HitTargets, hit_target};
use supraman_ui::icon::Icon;
use supraman_ui::surfaces::dialog;
use supraman_ui::{scroll, tokens};
use theme::ActiveTheme as _;

use super::{ALLOWS, path, small, title};
use crate::view::{FleetView, TabKind};
use crate::view::hand_tab::{HandLaunch, Untrusted};

const FAILED: &str = "Supraman could not record it. Run `claude` in the path above and accept the trust prompt.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Asking,
    Trusting,
    Failed,
}

pub struct TrustPage {
    /// The folder claude would trust ([`supraman_claude::trust_root`]).
    root: PathBuf,
    /// What starts in the tab once it does.
    launch: HandLaunch,
    state: State,
    /// Trust and start claude, or Retry.
    yes: FocusHandle,
    /// Cancel, or Open a shell there.
    other: FocusHandle,
}

impl TrustPage {
    /// What takes the keys: Enter's button.
    pub fn entry(&self) -> &FocusHandle {
        &self.yes
    }
}

impl FleetView {
    pub(in crate::view) fn show_trust_page(&mut self, id: u64, untrusted: Untrusted, launch: HandLaunch, cx: &mut Context<Self>) {
        self.hand_notices.extend(untrusted.failed);
        let page = TrustPage { root: untrusted.root, launch, state: State::Asking, yes: cx.focus_handle(), other: cx.focus_handle() };
        let (window, region, yes) = (self.window, self.panel_focus(id), page.yes.clone());
        let shown = self.is_shown(id);
        let Some(tab) = self.tab_mut(id) else { return };
        tab.trust = Some(page);
        if shown {
            cx.defer(move |cx| {
                let take = |_, window: &mut Window, cx: &mut gpui::App| {
                    if region.is_focused(window) {
                        focus::request(&yes, window, cx);
                    }
                };
                window.update(cx, take).ok();
            });
        }
        cx.notify();
    }

    /// For the screenshots: a [+] tab in `cwd` asking for `root`, or saying it `failed`; launches nothing.
    #[cfg(feature = "selftest")]
    pub fn shot_trust_tab(&mut self, root: PathBuf, cwd: PathBuf, failed: bool, cx: &mut Context<Self>) -> u64 {
        let launch = HandLaunch::new(cwd.clone(), "claude".into(), String::new());
        let id = self.push_tab(launch.title.clone(), TabKind::Shell, Some(cwd), cx);
        self.show_trust_page(id, Untrusted { root, failed: None }, launch, cx);
        if let Some(page) = self.trust_page_mut(id).filter(|_| failed) {
            page.state = State::Failed;
        }
        id
    }

    fn trust_page_mut(&mut self, id: u64) -> Option<&mut TrustPage> {
        self.tab_mut(id)?.trust.as_mut()
    }

    /// Has claude trust the folder, then starts the tab's claude in its place.
    fn trust_and_start(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(page) = self.trust_page_mut(id).filter(|p| p.state != State::Trusting) else { return };
        page.state = State::Trusting;
        let root = page.root.clone();
        let trust = self.record_trust(&root, cx);
        cx.spawn(async move |this, cx| {
            let trusted = trust.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.trust_page_mut(id) else { return };
                if trusted {
                    let launch = page.launch.clone();
                    this.hand_claude_in(Some(id), launch, cx);
                } else {
                    page.state = State::Failed;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn shell_at_trust_root(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(root) = self.trust_page_mut(id).map(|p| p.root.clone()) {
            self.turn_plain(id, root, "claude", cx);
        }
    }

    pub(in crate::view) fn render_trust_page(&self, id: u64, page: &TrustPage, hits: &HitTargets, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors().clone();
        let failed = page.state == State::Failed;
        let trusting = page.state == State::Trusting;
        let opened = &page.launch.cwd;
        let covers = (path_key(opened) != path_key(&page.root)).then(|| small(cx).child(format!("covers {}", opened.display())).child(hit_target(hits, format!("trust-covers-{id}"))));
        let button = |key: &str, words: &'static str| Button::new(hits, format!("trust-{key}-{id}")).label(words).size(Size::Medium);
        let yes = page.yes.clone();
        let default = |b: Button| b.relative().child(focus::ring_while(tokens::radius::S, move |window, _| yes.is_focused(window)));
        let start = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| this.trust_and_start(id, cx);
        let buttons = if failed {
            let shell = button("shell", "Open a shell there").fill(Fill::Outline);
            [default(button("retry", "Retry").acting(&page.yes, start, cx)), shell.acting(&page.other, move |this: &mut Self, _, cx| this.shell_at_trust_root(id, cx), cx)]
        } else {
            let yes = button("yes", "Trust and start claude").dimmed(trusting.then_some("claude is recording it…"));
            let yes = if trusting { yes.icon(Icon::Refresh).turning(true) } else { yes };
            let cancel = button("cancel", "Cancel").fill(Fill::Outline);
            [default(yes.acting(&page.yes, start, cx)), cancel.acting(&page.other, move |this: &mut Self, _, cx| this.close_panel(id, cx), cx)]
        };
        let line = Button::line().children(buttons);
        let question = div()
            .relative()
            .flex()
            .flex_col()
            .gap(tokens::space::L)
            .w_full()
            .max_w(dialog::WIDTH)
            .child(div().text_size(tokens::text::TITLE).font_weight(FontWeight::SEMIBOLD).child(title(&page.root)))
            .child(div().flex().flex_col().gap(tokens::space::XS).child(path(hits, format!("trust-path-{id}"), &page.root, cx)).children(covers))
            .when(failed, |d| d.child(div().relative().text_size(tokens::text::SMALL).child(FAILED).child(hit_target(hits, format!("trust-failed-{id}")))))
            .child(div().py(tokens::space::S).child(line))
            .when(!failed, |d| d.child(small(cx).child(ALLOWS)));
        let page_box = div().flex().flex_col().items_center().justify_center().min_h_full().p(tokens::space::PAGE).child(question);
        FocusOrder::new([page.yes.clone(), page.other.clone()])
            .on(div())
            .size_full()
            .bg(colors.editor_background)
            .text_color(colors.text)
            .child(scroll::area(gpui::SharedString::from(format!("trust-page-{id}"))).size_full().child(page_box))
            .into_any_element()
    }
}
