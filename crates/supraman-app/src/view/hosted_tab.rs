//! A [+] tab whose claude runs in claude's background host: the tab is `claude attach <id>`, its close and the quit detach.

use gpui::Context;
use supraman_claude::Session;

use super::{FleetView, TabKind};
use crate::hand::Launch;
use crate::hosted::Started;
use crate::tab_card;

impl FleetView {
    /// `id`'s claude was started in the host as `session`: recorded, its hand bound to it, the tab attached.
    pub(super) fn hosted_started(&mut self, id: u64, launch: &Launch, session: Session, cx: &mut Context<Self>) {
        let hand = match launch {
            Launch::Minted { name, .. } | Launch::Helped { name, .. } => Some(name.clone()),
            Launch::Plain | Launch::Unminted(_) => None,
        };
        let save = self.lifecycle.hosted.add(&session.session_id, Started { id: session.id.clone(), name: session.name.clone(), hand: hand.clone(), stopped: false });
        self.hosted_saved(save, cx);
        if let (Some(hands), Some(name)) = (self.lifecycle.hands.clone(), hand) {
            let sid = session.session_id.clone();
            cx.spawn(async move |this, cx| {
                let failed = cx.background_executor().spawn(async move { crate::hand::host(&hands, &name, &sid) }).await;
                this.update(cx, |this, cx| {
                    this.hand_notices.extend(failed);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        self.attach_hosted(id, &session, cx);
    }

    /// A hosted session's tab opened as its [+] tab looks: a bare attach, which wakes it if it sleeps.
    pub(super) fn wake_titled(&mut self, title: String, session: &Session, cx: &mut Context<Self>) -> u64 {
        let id = self.push_tab(title, TabKind::Shell, Some(session.cwd.clone()), cx);
        let started = self.lifecycle.hosted.get(&session.session_id).cloned();
        let save = self.lifecycle.hosted.set_stopped(&session.session_id, false);
        self.hosted_saved(save, cx);
        if let Some(tab) = self.tab_mut(id) {
            tab.hand = true;
            tab.hand_key = started.as_ref().and_then(|s| s.hand.clone());
            tab.session = Some(tab_card::session_label(&session.name, &session.session_id));
        }
        let attach = Session { id: started.map_or_else(|| session.id.clone(), |s| s.id), ..session.clone() };
        self.attach_hosted(id, &attach, cx);
        id
    }

    fn attach_hosted(&mut self, id: u64, session: &Session, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut(id) else { return };
        tab.hosted = Some(session.id.clone());
        tab.claude = Some(session.session_id.clone());
        tab.launched_session = Some(session.session_id.clone());
        tab.session_name = Some(session.name.clone());
        let command = crate::hosted::attach_command(&self.lifecycle.claude, &session.id);
        let shell = super::shells::powershell(vec!["-NoLogo".into(), "-NoProfile".into(), "-Command".into(), command]);
        self.start_terminal(id, shell, Some(session.cwd.clone()), cx);
    }

    /// Supraman stopped `session_id`: stopped, not asleep.
    pub(super) fn hosted_stopped(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let save = self.lifecycle.hosted.set_stopped(session_id, true);
        self.hosted_saved(save, cx);
    }

    fn hosted_saved(&mut self, save: Option<supraman_core::store::Save>, cx: &mut Context<Self>) {
        if save.is_some() {
            self.invalidate_tree();
        }
        self.save_off_thread(save, "Cannot save Supraman's background sessions", cx);
    }

    /// A session Supraman started in the host.
    pub(crate) fn is_hosted(&self, session_id: &str) -> bool {
        self.lifecycle.hosted.started(session_id)
    }
}
