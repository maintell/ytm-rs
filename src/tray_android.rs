//! The tray icon, on a system that has none.
//!
//! A phone has a status bar, and the notifications an app gets there come from the
//! system's own service, not from an icon the app adds and a menu it fills. "Close to
//! tray" has nowhere to close to, so this has the public items of `tray.rs` and does
//! nothing with them: `new` says why, and the setting that asked for a tray icon lifts
//! its own switch and shows that (see `ui/integrations.rs`), the way a desktop without
//! GTK or AppIndicator does.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Click,
    Toggle,
    PlayPause,
    Next,
    Prev,
    Recognize,
    Quit,
}

static INTERACTING: AtomicBool = AtomicBool::new(false);

/// How soon a second click makes a double-click. Nothing here clicks; keeping it the
/// same as a desktop without a system setting of its own.
pub fn double_click_time() -> std::time::Duration {
    std::time::Duration::from_millis(500)
}

/// The tray can't work here: the setting turns itself off and says why under it.
#[derive(Debug)]
pub struct Unsupported(pub String);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unsupported {}

pub struct Tray {
    shown: bool,
}

impl Tray {
    /// Refused: there is no icon to make.
    pub fn new(_icon: &crate::appicon::Variant, _wake: impl Fn() + Send + Sync + Clone + 'static) -> anyhow::Result<Self> {
        Err(Unsupported(crate::tr!("settings-tray-unavailable").to_string()).into())
    }

    pub fn set_shown(&mut self, shown: bool) {
        self.shown = shown;
    }

    pub fn set_now(&mut self, _song: Option<(&str, &str)>, _playing: bool) {}
}

/// Clicks since the last call: there are never any.
pub fn take() -> Vec<Cmd> {
    Vec::new()
}

/// The UI may be losing focus because a tray icon or menu is being used: never here.
pub fn interacting() -> bool {
    INTERACTING.load(Ordering::Relaxed)
}

pub fn finish_interaction() {
    INTERACTING.store(false, Ordering::Relaxed);
}