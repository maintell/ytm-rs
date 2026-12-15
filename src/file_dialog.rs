//! The file and message dialogs, which are `rfd`'s on a desktop.
//!
//! Android has no native file dialog to open, and `rfd` has no backend there, so the
//! same calls compile to one that picks nothing: a page that would open a picker
//! closes it at once, as if the listener had cancelled. Choosing a folder or a file
//! there goes through the system's storage picker instead, which the app gains when
//! its storage handling does.

#[cfg(desktop)]
pub use rfd::{FileDialog, MessageButtons, MessageDialog, MessageLevel};

/// Android's stand-in: every call returns nothing, the way a cancelled dialog does.
#[cfg(target_os = "android")]
mod none {
    use std::path::PathBuf;

    pub struct FileDialog;

    impl FileDialog {
        pub fn new() -> Self {
            Self
        }
        pub fn set_title(self, _title: impl Into<String>) -> Self {
            self
        }
        pub fn set_directory(self, _dir: impl Into<PathBuf>) -> Self {
            self
        }
        pub fn set_file_name(self, _name: impl Into<String>) -> Self {
            self
        }
        pub fn add_filter(self, _name: &str, _extensions: &[&str]) -> Self {
            self
        }
        pub fn pick_file(self) -> Option<PathBuf> {
            None
        }
        pub fn pick_files(self) -> Option<Vec<PathBuf>> {
            None
        }
        pub fn pick_folder(self) -> Option<PathBuf> {
            None
        }
        pub fn save_file(self) -> Option<PathBuf> {
            None
        }
    }

    #[derive(Clone, Copy)]
    pub enum MessageLevel {
        Info,
        Warning,
        Error,
    }

    #[derive(Clone, Copy)]
    pub enum MessageButtons {
        Ok,
    }

    pub struct MessageDialog;

    impl MessageDialog {
        pub fn new() -> Self {
            Self
        }
        pub fn set_level(self, _level: MessageLevel) -> Self {
            self
        }
        pub fn set_title(self, _title: impl Into<String>) -> Self {
            self
        }
        pub fn set_description(self, _description: impl Into<String>) -> Self {
            self
        }
        pub fn set_buttons(self, _buttons: MessageButtons) -> Self {
            self
        }
        /// The log has the whole story; there is no window to show it in here yet.
        pub fn show(self) {}
    }
}

#[cfg(target_os = "android")]
pub use none::{FileDialog, MessageButtons, MessageDialog, MessageLevel};