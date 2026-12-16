//! What Settings › Storage clears: what the app fetched and keeps only to be quicker, all
//! of which it fetches again when needed. Sign-in, settings, downloads (and their lyrics),
//! the helpers playback runs on, and logs stay.

use std::path::Path;
use std::sync::{Arc, Mutex};

/// Folders in the data folder that are only a cache.
const DIRS: &[&str] = &[
    // Covers and thumbnails, kept so the next launch shows them at once.
    "thumbs",
    // Romanized and translated lyrics.
    "translations",
    // Lyrics fetched for songs, kept so a replay or restart doesn't ask again.
    "lyrics_cache",
    // Recently played songs, kept whole so a replay opens at once (see `stream_cache`).
    "stream_cache",
    // The browser profile the lyrics check runs in (its token, `lyrics_jwt`, stays).
    "webview-lyrics",
    // Downloaded updates: an installer, an unpacked build, the last install's log.
    "updates",
    // Error reports from versions up to 0.2.11.
    "rustypipe_reports",
];

/// The folder of downloaded updates, left alone while one downloads or waits to install.
const UPDATES: &str = "updates";

/// Bytes the cache takes up.
pub fn size(data_dir: &Path) -> u64 {
    // Kept songs usually sit beside the exe rather than in the data folder (Settings ›
    // Storage shows where); the one in the data folder is counted with the rest above.
    let kept = crate::stream_cache::dir(data_dir);
    let kept = if counted_above(&kept, data_dir) { 0 } else { dir_size(&kept) };
    DIRS.iter().map(|d| dir_size(&data_dir.join(d))).sum::<u64>() + kept
}

/// Whether the folder kept songs are in is already counted, and cleared, as one of the data
/// folder's own (`DIRS`): the fallback folder, or the data folder itself, which Settings
/// must never empty.
fn counted_above(kept: &Path, data_dir: &Path) -> bool {
    kept == data_dir || kept == data_dir.join(crate::stream_cache::DIR)
}

/// Delete the cache, keeping downloaded updates when `keep_updates`. Files in use (the
/// lyrics check's window, if it's open) are skipped. Returns the bytes freed.
pub fn clear(data_dir: &Path, keep_updates: bool) -> u64 {
    let kept = crate::stream_cache::dir(data_dir);
    let kept = if counted_above(&kept, data_dir) { 0 } else { clear_dir(&kept) };
    DIRS.iter().filter(|d| !(keep_updates && **d == UPDATES)).map(|d| clear_dir(&data_dir.join(d))).sum::<u64>() + kept
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// Everything in `dir`, but `dir` itself stays: what's running writes into it.
fn clear_dir(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let mut freed = 0;
    for e in rd.flatten() {
        let path = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => {
                freed += clear_dir(&path);
                let _ = std::fs::remove_dir(&path);
            }
            Ok(_) => {
                let len = e.metadata().map_or(0, |m| m.len());
                if std::fs::remove_file(&path).is_ok() {
                    freed += len;
                }
            }
            Err(_) => {}
        }
    }
    freed
}

/// The cache's size as Settings shows it, measured and cleared off the UI thread.
#[derive(Default)]
pub struct Storage {
    inner: Arc<Mutex<Inner>>,
    /// When it was last measured (app time, s).
    measured: Option<f64>,
}

#[derive(Default)]
struct Inner {
    size: Option<u64>,
    clearing: bool,
    /// What the last clear freed, until it's said.
    freed: Option<u64>,
    /// A folder is being picked for kept songs, or they are being moved to it.
    moving: bool,
    /// What the last folder change did, until it's said.
    folder: Option<Folder>,
}

/// Settings › Storage's Change: the folder picked for kept songs, and what moving them
/// there did.
pub enum Folder {
    /// Kept songs moved from the old folder to the picked one.
    Moved(crate::stream_cache::Moved),
    /// The picked folder can't be written to: the setting stays as it was.
    Unwritable(std::path::PathBuf),
}

/// Measured again this often while Settings shows it: covers keep coming in.
const REMEASURE: f64 = 10.0;

impl Storage {
    /// The size, `None` until it's measured.
    pub fn size(&mut self, ctx: &egui::Context, data_dir: &Path, now: f64) -> Option<u64> {
        let stale = self.measured.is_none_or(|at| now - at > REMEASURE);
        // Not while the cache is being cleared or moved: what's measured then is neither
        // what was there nor what will be.
        let busy = {
            let g = self.inner.lock().unwrap();
            g.clearing || g.moving
        };
        if stale && !busy {
            self.measured = Some(now);
            let (inner, dir, ctx) = (self.inner.clone(), data_dir.to_owned(), ctx.clone());
            std::thread::spawn(move || {
                let n = size(&dir);
                inner.lock().unwrap().size = Some(n);
                ctx.request_repaint();
            });
        }
        self.inner.lock().unwrap().size
    }

    /// The size last measured, without measuring again.
    pub fn known(&self) -> Option<u64> {
        self.inner.lock().unwrap().size
    }

    pub fn clearing(&self) -> bool {
        self.inner.lock().unwrap().clearing
    }

    pub fn clear(&mut self, ctx: &egui::Context, data_dir: &Path, keep_updates: bool) {
        let mut g = self.inner.lock().unwrap();
        if g.clearing || g.moving {
            return;
        }
        g.clearing = true;
        drop(g);
        let (inner, dir, ctx) = (self.inner.clone(), data_dir.to_owned(), ctx.clone());
        std::thread::spawn(move || {
            let freed = clear(&dir, keep_updates);
            let left = size(&dir);
            log::info!("storage: cleared the cache, {freed} bytes freed, {left} left");
            let mut g = inner.lock().unwrap();
            (g.size, g.freed, g.clearing) = (Some(left), Some(freed), false);
            drop(g);
            ctx.request_repaint();
        });
    }

    /// What the last clear freed, once.
    pub fn take_freed(&self) -> Option<u64> {
        self.inner.lock().unwrap().freed.take()
    }

    /// Whether a folder is being picked, or the kept songs moved to it.
    pub fn moving(&self) -> bool {
        self.inner.lock().unwrap().moving
    }

    /// Settings › Storage's Change: pick a folder off the UI thread, keep songs in it from
    /// now on, and take the kept ones along. A folder the app can't write to is turned
    /// down, leaving the setting as it was.
    pub fn change_folder(&mut self, ctx: &egui::Context, data_dir: &Path) {
        let mut g = self.inner.lock().unwrap();
        if g.moving || g.clearing {
            return;
        }
        g.moving = true;
        drop(g);
        let (inner, data_dir, ctx) = (self.inner.clone(), data_dir.to_owned(), ctx.clone());
        std::thread::spawn(move || {
            let from = crate::stream_cache::dir(&data_dir);
            let picked = crate::ui::picking(|| {
                rfd::FileDialog::new().set_title(crate::tr!("settings-cache-folder")).set_directory(&from).pick_folder()
            });
            // A folder of the cache's own inside the one picked: what it clears and evicts
            // is then only ever its own files, whatever else lives in that folder. A
            // `stream_cache` folder picked itself (the picker opens on the one in use) is
            // that folder already.
            let own = Path::new(crate::stream_cache::DIR);
            let happened = match picked {
                Some(picked) => {
                    let to = if picked.file_name() == own.file_name() { picked.clone() } else { picked.join(crate::stream_cache::DIR) };
                    if !crate::stream_cache::writable(&to) {
                        // Said as the folder picked, not the one inside it that couldn't be made.
                        Some(Folder::Unwritable(picked))
                    } else {
                        let mut prefs = crate::stream_cache::prefs();
                        prefs.dir = to.display().to_string();
                        crate::stream_cache::set_prefs(prefs);
                        let moved = crate::stream_cache::migrate(&from, &to);
                        crate::stream_cache::trim(&data_dir);
                        log::info!("storage: kept songs moved to {} ({moved:?})", to.display());
                        Some(Folder::Moved(moved))
                    }
                }
                // Closed without picking: nothing changed, and nothing to say.
                None => None,
            };
            let mut g = inner.lock().unwrap();
            (g.folder, g.moving, g.size) = (happened, false, None);
            drop(g);
            ctx.request_repaint();
        });
    }

    /// What the last folder change did, once.
    pub fn take_folder(&self) -> Option<Folder> {
        self.inner.lock().unwrap().folder.take()
    }

    /// Measure again next frame: the folder's size changed under it.
    pub fn remeasure(&mut self) {
        self.measured = None;
    }
}

/// `bytes` for people, in the app's language: "0 MB", "12 MB", "1.4 GB" ("1,4 GB" in German).
pub fn size_text(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mb = bytes as f64 / MB;
    if mb >= 1024.0 {
        crate::tr!("settings-size-gb", size = crate::i18n::decimal(&format!("{:.1}", mb / 1024.0)))
    } else if bytes > 0 && mb < 1.0 {
        crate::tr!("settings-size-under-mb").to_owned()
    } else {
        crate::tr!("settings-size-mb", size = (mb.round() as u64).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clears_the_cache_and_keeps_the_rest() {
        // Kept songs are counted too, and their folder is a global setting: no other
        // test may point it somewhere else while this one counts bytes.
        let _quiet = crate::stream_cache::quiet();
        let dir = std::env::temp_dir().join("ytm-rs-cache-test");
        let _ = std::fs::remove_dir_all(&dir);
        // A folder of the test's own: the real one would be beside the test binary, and
        // whatever another run left there is nobody's to count.
        crate::stream_cache::set_prefs(crate::stream_cache::Prefs {
            dir: dir.join("kept").display().to_string(),
            ..crate::stream_cache::Prefs::default()
        });
        for (path, len) in [
            ("thumbs/a", 100),
            ("webview-lyrics/EBWebView/Default/Cookies", 50),
            ("updates/ytm-rs-setup.exe", 1000),
            ("lyrics/song.lrc", 7),
            ("webview/Cookies", 9),
            ("app.ron", 3),
            ("lyrics_jwt", 2),
            ("kept/song.bin", 40),
            ("kept/song.json", 2),
        ] {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, vec![0u8; len]).unwrap();
        }
        assert_eq!(size(&dir), 1192);
        assert_eq!(clear(&dir, true), 192);
        assert!(dir.join("updates/ytm-rs-setup.exe").exists());
        assert!(dir.join("thumbs").is_dir() && !dir.join("thumbs/a").exists());
        assert!(!dir.join("webview-lyrics/EBWebView").exists());
        assert!(!dir.join("kept/song.bin").exists(), "a kept song outlived the clear");
        assert_eq!(clear(&dir, false), 1000);
        assert_eq!(size(&dir), 0);
        for kept in ["lyrics/song.lrc", "webview/Cookies", "app.ron", "lyrics_jwt"] {
            assert!(dir.join(kept).exists(), "{kept}");
        }
        crate::stream_cache::set_prefs(crate::stream_cache::Prefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes_read_plainly() {
        assert_eq!(size_text(0), "0 MB");
        assert_eq!(size_text(1000), "Less than 1 MB");
        assert_eq!(size_text(98 * 1024 * 1024 + 300_000), "98 MB");
        assert_eq!(size_text(1536 * 1024 * 1024), "1.5 GB");
    }
}
