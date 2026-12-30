use std::sync::{Arc, Mutex};

use gpui::AppContext as _;

use crate::hand::Hands;
use crate::hosted::Hosted;

/// The window's [+] hands, the sessions it started in claude's background host, and the quit that releases the rest.
pub struct Lifecycle {
    pub(super) hands: Option<Arc<Mutex<Hands>>>,
    pub(super) hosted: Hosted,
    /// The `claude` that starts, lists, stops and attaches hosted sessions; a selftest's fake host.
    pub(crate) claude: supraman_claude::Claude,
    pub(super) untrusted: gpui::Entity<super::trust::Untrusted>,
    /// The last run's hand tokens are released, so a reopened tab's mint is not revoked with them.
    pub(super) hands_ready: bool,
    pub(super) hands_released: bool,
    pub(super) quit_release: Option<gpui::Task<()>>,
    pub(super) quitting: bool,
    pub(super) quit_asked: bool,
}

impl Lifecycle {
    pub fn new(hands: Option<Arc<Mutex<Hands>>>, cx: &mut gpui::App) -> Self {
        Self {
            hands_ready: hands.is_none(),
            hands,
            hosted: Hosted::default(),
            claude: claude(),
            untrusted: cx.new(|_| Default::default()),
            hands_released: false,
            quit_release: None,
            quitting: false,
            quit_asked: false,
        }
    }
}

#[cfg(not(test))]
fn claude() -> supraman_claude::Claude {
    supraman_claude::Claude::default()
}

/// No program: a test never runs the user's claude.
#[cfg(test)]
fn claude() -> supraman_claude::Claude {
    supraman_claude::Claude::new("supraman-test-has-no-claude")
}
