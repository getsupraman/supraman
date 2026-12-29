//! What a terminal's output and a render cost: a frame only for a shown terminal, no folder tree walk.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Entity, Modifiers, Subscription, TestAppContext, VisualTestContext, point, px, size};
use supraman_core::folders::{Entries, Entry, FolderEntry};
use supraman_term::{Event, Terminal};
use supraman_ui::surfaces::hover_card::LAST_CARD;

use crate::tab_card::PLACED;
use crate::view::FleetView;
use crate::view::dock::tests::{draw, shell, window};
use crate::view::term::HIDDEN_TITLES_EVERY;

/// A shell tab whose terminal's events the window follows, as a started one's.
fn followed(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> (u64, Entity<Terminal>) {
    let (id, terminal) = shell(view, cx);
    view.update(cx, |_, cx| FleetView::follow_terminal(id, &terminal, cx));
    (id, terminal)
}

fn emit(terminal: &Entity<Terminal>, event: Event, cx: &mut VisualTestContext) {
    terminal.update(cx, |_, cx| cx.emit(event));
    cx.run_until_parked();
}

/// The window's notifies, each a render of the whole view.
fn notifies(view: &Entity<FleetView>, cx: &mut VisualTestContext) -> (Rc<Cell<usize>>, Subscription) {
    let count = Rc::new(Cell::new(0));
    let seen = count.clone();
    let sub = cx.update(|_, cx| cx.observe(view, move |_, _| seen.set(seen.get() + 1)));
    (count, sub)
}

fn activate(view: &Entity<FleetView>, id: u64, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| v.activate_tab(id, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn hidden_terminals_output_renders_nothing_and_a_shown_ones_renders(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let hidden: Vec<_> = (0..20).map(|_| followed(&view, cx)).collect();
    let (tab, front) = followed(&view, cx);
    let (panel, beside) = followed(&view, cx);
    assert!(view.update(cx, |v, cx| v.add_panel(tab, panel, cx)));
    activate(&view, tab, cx);
    draw(&view, cx);
    let (count, _sub) = notifies(&view, cx);

    for _ in 0..3 {
        hidden.iter().for_each(|(_, t)| emit(t, Event::Wakeup, cx));
    }
    assert_eq!(count.get(), 0, "60 outputs of 20 hidden terminals");

    emit(&front, Event::Wakeup, cx);
    assert_eq!(count.get(), 1, "the active tab's own");
    emit(&beside, Event::Wakeup, cx);
    assert_eq!(count.get(), 2, "a panel in its dock");

    activate(&view, hidden[0].0, cx);
    count.set(0);
    emit(&front, Event::Wakeup, cx);
    emit(&beside, Event::Wakeup, cx);
    assert_eq!(count.get(), 0, "a dock no longer shown");
    emit(&hidden[0].1, Event::Wakeup, cx);
    assert_eq!(count.get(), 1, "the tab now shown");
}

#[gpui::test]
fn a_hidden_terminals_output_still_wakes_its_tabs_watchers(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let (id, terminal) = followed(&view, cx);
    followed(&view, cx);
    let (watch, mut woken) = supraman_runtime::nudge::nudge();
    view.update(cx, |v, _| v.tab_mut(id).expect("the tab").watchers.push(watch));
    let executor = cx.executor();
    let done = Rc::new(Cell::new(false));
    let set = done.clone();
    cx.update(|_, cx| {
        cx.spawn(async move |_| {
            woken.wait(&executor, Duration::from_secs(3600)).await;
            set.set(true);
        })
        .detach();
    });
    cx.run_until_parked();
    assert!(!done.get(), "nothing yet");
    emit(&terminal, Event::Wakeup, cx);
    assert!(done.get());
}

#[gpui::test]
fn every_way_a_hidden_terminal_comes_to_be_shown_paints_it_at_once(cx: &mut TestAppContext) {
    type Show = fn(&mut FleetView, u64, u64, &mut gpui::Context<FleetView>);
    let ways: [(&str, Show); 4] = [
        ("its tab activated", |v, hidden, _, cx| v.activate_tab(hidden, cx)),
        ("its panel shown", |v, hidden, _, cx| v.show_panel(hidden, cx)),
        ("the active tab closed", |v, _, front, cx| v.close_tab(front, cx)),
        ("docked in the active tab", |v, hidden, front, cx| assert!(v.add_panel(front, hidden, cx))),
    ];
    let (view, cx) = window(cx);
    for (i, (way, show)) in ways.into_iter().enumerate() {
        let (hidden, terminal) = followed(&view, cx);
        let (front, _) = followed(&view, cx);
        draw(&view, cx);
        cx.simulate_resize(size(px(1000. + 40. * i as f32), px(700.)));
        cx.run_until_parked();
        emit(&terminal, Event::Wakeup, cx);
        let grid = |cx: &mut VisualTestContext| terminal.read_with(cx, |t, _| t.last_content().terminal_bounds);
        let (count, _sub) = notifies(&view, cx);
        let before = grid(cx);

        view.update(cx, |v, cx| show(v, hidden, front, cx));
        cx.run_until_parked();
        assert!(count.get() > 0, "{way}: the window renders");
        assert_ne!(grid(cx), before, "{way}: its grid is synced by a paint");
    }
}

#[gpui::test]
fn a_hidden_terminals_title_still_reaches_its_label(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let (id, terminal) = followed(&view, cx);
    followed(&view, cx);
    draw(&view, cx);
    let (count, _sub) = notifies(&view, cx);
    terminal.update(cx, |t, _| t.breadcrumb_text = "fix the tray".into());
    emit(&terminal, Event::BreadcrumbsChanged, cx);
    assert_eq!(view.read_with(cx, |v, _| v.tab(id).map(|t| t.label())).as_deref(), Some("fix the tray"));
    assert_eq!(view.read_with(cx, |v, cx| v.open_tab_rows(cx).into_iter().find(|r| r.id == id).map(|r| r.label)).as_deref(), Some("fix the tray"), "its Open Tabs row");
    assert!(count.get() > 0, "the strip renders");
    count.set(0);
    emit(&terminal, Event::TitleChanged, cx);
    assert!(count.get() > 0, "its foreground process changed");
}

fn title(terminal: &Entity<Terminal>, title: &str, cx: &mut VisualTestContext) {
    terminal.update(cx, |t, _| t.breadcrumb_text = title.into());
    emit(terminal, Event::BreadcrumbsChanged, cx);
}

fn label(view: &Entity<FleetView>, id: u64, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.tab(id).expect("the tab").label())
}

/// No cursor blinks in an inactive window, so every notify counted is a title's.
fn unblinking(view: &Entity<FleetView>, cx: &mut VisualTestContext) {
    cx.deactivate_window();
    draw(view, cx);
}

fn pass(time: Duration, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

#[gpui::test]
fn title_changes_resolve_no_tab(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let tabs: Vec<_> = (0..20).map(|_| followed(&view, cx)).collect();
    // these shells have no process, so any run of `resolve_tabs` clears `claude`
    let set = |cx: &mut VisualTestContext| view.update(cx, |v, _| tabs.iter().for_each(|(id, _)| v.tab_mut(*id).expect("the tab").claude = Some(format!("sid-{id}"))));
    let resolved = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| tabs.iter().filter(|(id, _)| v.tab(*id).expect("the tab").claude.is_none()).count());
    set(cx);
    let mut runs = 0;
    for i in 0..50 {
        let (_, terminal) = &tabs[i % tabs.len()];
        title(terminal, &format!("step {i}"), cx);
        runs += usize::from(resolved(cx) > 0);
        emit(terminal, Event::TitleChanged, cx);
        runs += usize::from(resolved(cx) > 0);
        set(cx);
    }
    assert_eq!(runs, 0, "50 titles and 50 process changes");

    view.update(cx, |v, cx| v.resolve_tabs(cx));
    cx.run_until_parked();
    assert_eq!(resolved(cx), tabs.len(), "a run is seen");
}

#[gpui::test]
fn hidden_tabs_titles_redraw_together_and_every_label_is_current(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let hidden: Vec<_> = (0..20).map(|_| followed(&view, cx)).collect();
    followed(&view, cx);
    unblinking(&view, cx);
    let (count, _sub) = notifies(&view, cx);

    for i in 0..50 {
        title(&hidden[i % hidden.len()].1, &format!("step {i}"), cx);
    }
    assert_eq!(count.get(), 1, "the first change's");
    pass(HIDDEN_TITLES_EVERY, cx);
    assert_eq!(count.get(), 2, "the other 49 together");
    for (n, (id, _)) in hidden.iter().enumerate() {
        let last = (0..50).rev().find(|i| i % hidden.len() == n).expect("each tab changed");
        assert_eq!(label(&view, *id, cx), format!("step {last}"));
    }

    title(&hidden[0].1, "just after a redraw", cx);
    assert_eq!(count.get(), 2, "a redraw at a wait's end starts the next wait");
    pass(HIDDEN_TITLES_EVERY, cx);
    assert_eq!(count.get(), 3);
    pass(HIDDEN_TITLES_EVERY * 10, cx);
    assert_eq!(count.get(), 3, "nothing changed, nothing redrawn");
    title(&hidden[1].1, "after a quiet time", cx);
    assert_eq!(count.get(), 4, "at once again");
}

#[gpui::test]
fn a_shown_tabs_title_redraws_at_once_and_an_unchanged_one_never(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let (hidden, behind) = followed(&view, cx);
    let (tab, front) = followed(&view, cx);
    let (panel, beside) = followed(&view, cx);
    assert!(view.update(cx, |v, cx| v.add_panel(tab, panel, cx)));
    activate(&view, tab, cx);
    unblinking(&view, cx);
    let (count, _sub) = notifies(&view, cx);

    title(&front, "one", cx);
    title(&front, "two", cx);
    assert_eq!((count.get(), label(&view, tab, cx)), (2, "two".into()), "the active tab's, each at once");
    title(&beside, "three", cx);
    assert_eq!(count.get(), 3, "a panel in its dock");
    title(&behind, "four", cx);
    pass(HIDDEN_TITLES_EVERY, cx);

    count.set(0);
    title(&front, "two", cx);
    title(&front, "  two\t", cx);
    title(&behind, "four", cx);
    pass(HIDDEN_TITLES_EVERY * 2, cx);
    assert_eq!((count.get(), label(&view, hidden, cx)), (0, "four".into()), "the labels read the same");
}

/// The hover card of tab `id`, the pointer resting on it past the tooltip delay.
fn card(view: &Entity<FleetView>, id: u64, cx: &mut VisualTestContext) -> String {
    cx.simulate_mouse_move(point(px(1.), px(690.)), None, Modifiers::none());
    draw(view, cx);
    let bounds = view.read_with(cx, |v, _| v.hits.borrow().get(&format!("tab-{id}")).map(|h| h.bounds)).expect("the tab paints");
    LAST_CARD.with(|l| l.borrow_mut().take());
    cx.simulate_mouse_move(point(bounds.left() + px(12.), bounds.center().y), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    LAST_CARD.with(|l| l.borrow().clone()).expect("a card")
}

#[gpui::test]
fn renders_never_place_a_tab_and_its_card_follows_the_folders_and_its_cwd(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let ids: Vec<u64> = (0..5).map(|_| followed(&view, cx).0).collect();
    let list = |group: &str| Entries::new(vec![Entry::Group { name: group.into(), folders: vec![FolderEntry::new(r"C:\demo\alpha"), FolderEntry::new(r"C:\demo\beta")] }]);
    let set = |entries: Entries, cwd: &str, cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| {
            v.listed.entries = entries;
            v.listed_changed(cx);
            ids.iter().for_each(|id| v.tab_mut(*id).expect("the tab").cwd = Some(PathBuf::from(cwd)));
        });
        draw(&view, cx);
    };
    set(list("one"), r"C:\demo\alpha\src", cx);
    let before = PLACED.get();
    for _ in 0..10 {
        draw(&view, cx);
    }
    assert_eq!(PLACED.get(), before, "20 renders of 5 tabs");

    let shown = card(&view, ids[0], cx);
    assert!(shown.contains("\ngroup  one\nrepo  alpha\n"), "{shown}");
    assert!(PLACED.get() > before, "the counter counts the card's own");
    set(list("two"), r"C:\demo\alpha\src", cx);
    let shown = card(&view, ids[0], cx);
    assert!(shown.contains("\ngroup  two\nrepo  alpha\n"), "the folder list changed: {shown}");
    set(list("two"), r"C:\demo\beta", cx);
    let shown = card(&view, ids[0], cx);
    assert!(shown.contains("\ngroup  two\nrepo  beta\n"), "the tab's cwd changed: {shown}");
}
