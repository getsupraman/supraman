//! [`SectionHeader`]: a [`super::Stack`] pane's header row: a chevron, an icon and title, a count, hover actions in the
//! count's place and actions after it, on the ghost's fills with a hairline above; the owner gives its key and handlers.

use gpui::{AnyElement, App, ClickEvent, Div, FontWeight, MouseButton, MouseDownEvent, Pixels, RenderOnce, SharedString, Window, div, prelude::*, px};
use theme::ActiveTheme as _;

use crate::controls::{badge, button};
use crate::hit::{HitTargets, hit_target};
use crate::icon::Icon;
use crate::label::{Label, LabelMark};
use crate::themes::secondary;
use crate::tokens::{self, Text};

/// A header's look: `Caption` the Git ref panel's (small, semibold, muted, the count as muted words), `Title` the
/// sidebar's (body text, bold, the count a `badge`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeaderLook {
    #[default]
    Caption,
    Title,
}

impl HeaderLook {
    fn text(self) -> Text {
        match self {
            HeaderLook::Caption => tokens::text::SMALL,
            HeaderLook::Title => tokens::text::TITLE,
        }
    }

    fn icon(self) -> f32 {
        match self {
            HeaderLook::Caption => tokens::icon::S,
            HeaderLook::Title => tokens::icon::M,
        }
    }
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnMenu = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// A pane's header under `key` (its element id, hover group and hit key): a click is `on_toggle`, a right-click `on_menu`.
#[derive(IntoElement)]
pub struct SectionHeader {
    hits: HitTargets,
    key: SharedString,
    title: SharedString,
    icon: Option<Icon>,
    open: Option<bool>,
    count: Option<SharedString>,
    count_key: Option<String>,
    look: HeaderLook,
    reveal: Option<AnyElement>,
    actions: Vec<AnyElement>,
    height: Pixels,
    slot: Pixels,
    on_toggle: Option<OnClick>,
    on_menu: Option<OnMenu>,
}

impl SectionHeader {
    pub fn new(hits: &HitTargets, key: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            hits: hits.clone(),
            key: key.into(),
            title: title.into(),
            icon: None,
            open: None,
            count: None,
            count_key: None,
            look: HeaderLook::default(),
            reveal: None,
            actions: Vec::new(),
            height: tokens::bar::HEADER,
            slot: px(crate::list::tree::LEAD),
            on_toggle: None,
            on_menu: None,
        }
    }

    /// The icon before the title.
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Its chevron, down while `open`; without one the header has no chevron slot.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    pub fn count(mut self, words: impl Into<SharedString>) -> Self {
        self.count = Some(words.into());
        self
    }

    /// Records the count's place under `key`.
    pub fn count_key(mut self, key: impl Into<String>) -> Self {
        self.count_key = Some(key.into());
        self
    }

    pub fn look(mut self, look: HeaderLook) -> Self {
        self.look = look;
        self
    }

    /// Shown in the count's place while the header is hovered (a `Button::reveal` on the header's key).
    pub fn reveal(mut self, action: Option<AnyElement>) -> Self {
        self.reveal = action;
        self
    }

    /// Always shown, after the count.
    pub fn action(mut self, action: Option<AnyElement>) -> Self {
        self.actions.extend(action);
        self
    }

    /// The row's height, `tokens::bar::HEADER` unless given.
    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    /// The chevron's slot, `list::tree::LEAD` unless given, so the title lines up with a tree's names.
    pub fn slot(mut self, width: Pixels) -> Self {
        self.slot = width;
        self
    }

    pub fn on_toggle(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }

    pub fn on_menu(mut self, handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_menu = Some(Box::new(handler));
        self
    }

    /// The icon, title and count alone, with no chevron or row: the line a card over the pane shows.
    pub fn heading(&mut self, cx: &App) -> Div {
        let muted = secondary(cx.theme().colors());
        let mark = self.icon.map(|icon| LabelMark::Svg(icon.svg(self.look.icon(), muted)));
        let title = Label::new(self.title.clone()).mark_if(mark).gap(tokens::space::M).size(self.look.text());
        let line = div().flex().items_center().gap_1p5().w_full().min_w_0();
        match self.look {
            HeaderLook::Caption => line.child(title.color(muted).font_weight(FontWeight::SEMIBOLD).flex_1()).child(self.counted(cx)),
            HeaderLook::Title => line.child(title.font_weight(FontWeight::BOLD).flex_none()).children(self.count.take().map(|n| badge::words(n, cx))).child(div().flex_1()).children(self.revealed()),
        }
    }

    /// The count, with the hover action over it.
    fn counted(&mut self, cx: &App) -> AnyElement {
        let muted = secondary(cx.theme().colors());
        let count = div().flex_none().pr_1().text_xs().text_color(muted).children(self.count.take());
        let place = self.count_key.take().map(|key| hit_target(&self.hits, key));
        match self.reveal.take() {
            Some(action) => div()
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .child(count.group_hover(self.key.clone(), |s| s.opacity(0.)))
                .children(place)
                .child(div().absolute().top_0().bottom_0().right_0().flex().items_center().child(action))
                .into_any_element(),
            None => count.children(place).into_any_element(),
        }
    }

    fn revealed(&mut self) -> Option<AnyElement> {
        let action = self.reveal.take()?;
        Some(div().relative().flex().flex_none().items_center().child(action).children(self.count_key.take().map(|key| hit_target(&self.hits, key))).into_any_element())
    }
}

impl RenderOnce for SectionHeader {
    fn render(mut self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let heading = self.heading(cx);
        let line = match self.open {
            Some(open) => {
                let chevron = if open { Icon::ChevronDown } else { Icon::ChevronRight };
                let mark = LabelMark::Svg(chevron.svg(self.look.icon(), secondary(cx.theme().colors())));
                Label::element(heading).mark(mark).slot(self.slot).gap(Pixels::ZERO).size(self.look.text()).flex_1().into_any_element()
            }
            None => heading.flex_1().into_any_element(),
        };
        let row = button::ghost(&self.hits, self.key.clone(), cx)
            .child(crate::popup::open_fill(self.hits.key(&self.key)))
            .flex()
            .items_center()
            .h(self.height)
            .px_2()
            .border_t(tokens::stroke::HAIRLINE)
            .border_color(cx.theme().colors().border_variant)
            .child(line)
            .children(self.actions);
        let row = match self.on_menu {
            Some(menu) => row.on_mouse_down(MouseButton::Right, move |e, window, cx| {
                cx.stop_propagation();
                menu(e, window, cx);
            }),
            None => row,
        };
        match self.on_toggle {
            Some(toggle) => row.on_click(toggle),
            None => row,
        }
    }
}
