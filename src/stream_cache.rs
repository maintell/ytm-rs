//! Recently played songs kept on disk: replaying one, or having it come round again in
//! a queue, opens it without touching the network. Only whole files are kept, and only
//! the newest within the configured limit.
//!
//! Everything here is a cache: deleting the folder costs a re-download, nothing else.
//! Settings › Storage shows it, changes its folder and limits, and clears it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use crate::stream::Shared;

/// The folder kept songs live in, beside the exe, in the data folder where the app can't
/// write beside itself, or where Settings › Storage says.
pub const DIR: &str = "stream_cache";

/// A song larger than this isn't kept: long mixes and whole albums in one video are
/// fetched again rather than crowding out the songs that would be replayed.
const MAX_SONG: u64 = 24 * 1024 * 1024;

const GB: u64 = 1024 * 1024 * 1024;

/// Settings › Storage: how much room kept songs may take (`cap_gb` 0: no limit), how
/// many songs ahead are fetched whole, whether liked songs are kept while nothing
/// plays, and a folder of one's own (empty: the app's default, beside the exe).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Prefs {
    pub cap_gb: u64,
    pub prefetch: u64,
    pub idle_liked: bool,
    pub dir: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { cap_gb: 4, prefetch: 5, idle_liked: true, dir: String::new() }
    }
}

static PREFS: LazyLock<Mutex<Prefs>> = LazyLock::new(|| Mutex::new(Prefs::default()));

pub fn prefs() -> Prefs {
    PREFS.lock().unwrap().clone()
}

pub fn set_prefs(p: Prefs) {
    *PREFS.lock().unwrap() = p;
}

/// Songs ahead of the playing one that are fetched whole: 1 at least, 30 at most.
pub fn prefetch_count() -> usize {
    (prefs().prefetch as usize).clamp(1, 30)
}

/// Bytes kept songs may take; 0 means no limit.
pub fn cap_bytes() -> u64 {
    prefs().cap_gb.saturating_mul(GB)
}

/// What `count` songs roughly take, in whole GB: a typical song is about 4 MB.
pub fn estimate_gb(count: usize) -> u64 {
    (count as u64 * 4 * 1024 * 1024).div_ceil(GB).max(1)
}

/// Where kept songs live: the folder set in Settings, else `stream_cache` beside the
/// exe (so it sits with the app and is easy to find), else the data folder, for the
/// installs whose own folder can't be written to (a .deb's `/usr/lib/ytm-rs`, an
/// AppImage's read-only mount, a `.app` run from the disk image).
pub fn dir(data_dir: &Path) -> PathBuf {
    let custom = PREFS.lock().unwrap().dir.trim().to_owned();
    if !custom.is_empty() {
        return PathBuf::from(custom);
    }
    let beside = beside_exe();
    let can = beside.as_deref().is_some_and(writable_beside);
    default_dir(data_dir, beside, can)
}

/// Where kept songs go with no folder set: beside the exe when the app can write there,
/// else the data folder.
fn default_dir(data_dir: &Path, beside: Option<PathBuf>, can_write_beside: bool) -> PathBuf {
    match beside {
        Some(p) if can_write_beside => p,
        _ => data_dir.join(DIR),
    }
}

/// `stream_cache` beside the exe: where a portable build keeps it. Asked once: `dir` is
/// on the path of every song kept or opened.
fn beside_exe() -> Option<PathBuf> {
    static BESIDE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    BESIDE.get_or_init(|| std::env::current_exe().ok()?.parent().map(|p| p.join(DIR))).clone()
}

/// Whether the app can keep songs beside its own exe. Asked once: a folder that can't be
/// written to now won't become writable during the run.
fn writable_beside(dir: &Path) -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN.get_or_init(|| {
        let Some(parent) = dir.parent() else { return false };
        // A file of our own in the exe's folder, not the cache folder itself: an install
        // that can't be written to shouldn't be left with an empty folder in it.
        let probe = parent.join(format!(".ytm-rs-write-{}", std::process::id()));
        let wrote = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(&probe);
        wrote && std::fs::create_dir_all(dir).is_ok()
    })
}

/// Whether the app can keep songs in `dir`: made when it's missing, and a file of ours
/// written in it. Settings › Storage asks before it takes a folder as the cache's own.
pub fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".ytm-rs-write");
    let wrote = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    wrote
}

/// Settings › Storage's Open: the kept songs, in the file manager.
pub fn open_folder(data_dir: &Path) {
    let dir = dir(data_dir);
    let _ = std::fs::create_dir_all(&dir);
    crate::downloads::open_dir(&dir);
}

/// What moving the kept songs from one folder to another did.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Moved {
    /// Songs that arrived in the new folder.
    pub songs: usize,
    /// Songs left behind because the move failed (a folder that stopped being writable).
    pub failed: usize,
}

/// Move kept songs to `to`, for Settings › Storage changing the folder. Songs `to` already
/// has keep its copy: this is a cache, so neither copy is worth preferring. Runs on the
/// caller's thread, so call it off the UI one: a few GB take a while.
pub fn migrate(from: &Path, to: &Path) -> Moved {
    let mut moved = Moved::default();
    if from == to || !from.is_dir() {
        return moved;
    }
    let Ok(rd) = std::fs::read_dir(from) else { return moved };
    if std::fs::create_dir_all(to).is_err() {
        moved.failed = rd.flatten().filter(|e| kept_song(&e.path())).count();
        return moved;
    }
    for e in rd.flatten() {
        let path = e.path();
        let Some(ext) = path.extension().and_then(|x| x.to_str()) else { continue };
        // A half-written one from an interrupted download is worth nothing anywhere.
        if ext == "part" {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if ext != "bin" && ext != "json" {
            continue;
        }
        let Some(name) = path.file_name() else { continue };
        let song = ext == "bin";
        let dest = to.join(name);
        let done = if dest.exists() {
            // The new folder has it already: this copy is the spare one.
            std::fs::remove_file(&path).is_ok()
        } else {
            move_file(&path, &dest)
        };
        match (done, song) {
            (true, true) => moved.songs += 1,
            (false, true) => moved.failed += 1,
            _ => {}
        }
    }
    // Gone, when everything in it went: one empty folder less to explain.
    let _ = std::fs::remove_dir(from);
    moved
}

/// Whether `path` is a song kept whole, rather than the notes that let it be played.
fn kept_song(path: &Path) -> bool {
    path.extension().and_then(|x| x.to_str()) == Some("bin")
}

/// `from` to `to`: a rename where both folders sit on one disk, else a copy that only
/// takes the original's place once it's whole.
fn move_file(from: &Path, to: &Path) -> bool {
    if std::fs::rename(from, to).is_ok() {
        return true;
    }
    let part = to.with_extension("part");
    if std::fs::copy(from, &part).is_err() || std::fs::rename(&part, to).is_err() {
        let _ = std::fs::remove_file(&part);
        return false;
    }
    let _ = std::fs::remove_file(from);
    true
}

fn bin(dir: &Path, video_id: &str) -> PathBuf {
    dir.join(format!("{video_id}.bin"))
}

fn meta(dir: &Path, video_id: &str) -> PathBuf {
    dir.join(format!("{video_id}.json"))
}

/// What a kept song needs to be played again: the file itself is the audio.
#[derive(serde::Serialize, serde::Deserialize)]
struct Meta {
    duration_ms: u64,
    loudness_db: Option<f32>,
}

/// Whether `video_id` is kept whole already.
pub fn has(data_dir: &Path, video_id: &str) -> bool {
    let dir = dir(data_dir);
    bin(&dir, video_id).is_file() && meta(&dir, video_id).is_file()
}

/// A kept song, ready to play; `None` when it isn't kept (or can't be read).
///
/// A hit counts as a use: the meta file is written again, which is what the eviction
/// order reads (nothing else would touch a file that is only read).
pub fn get(data_dir: &Path, video_id: &str) -> Option<Arc<Shared>> {
    let dir = dir(data_dir);
    let raw = std::fs::read(meta(&dir, video_id)).ok()?;
    let parsed: Meta = serde_json::from_slice(&raw).ok()?;
    let bytes = std::fs::read(bin(&dir, video_id)).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let _ = std::fs::write(meta(&dir, video_id), &raw);
    log::debug!("stream cache: {video_id} ({} bytes)", bytes.len());
    Some(Shared::from_bytes(bytes, parsed.duration_ms, parsed.loudness_db))
}

/// Keep a finished stream for the next play, then drop the oldest kept songs past the limit.
pub fn put(data_dir: &Path, video_id: &str, bytes: Vec<u8>, duration_ms: u64, loudness_db: Option<f32>) {
    if bytes.is_empty() || bytes.len() as u64 > MAX_SONG {
        return;
    }
    let dir = dir(data_dir);
    // Said out loud: a folder that can't be written to is a cache that never fills, and
    // Settings shows it as working. (Settings › Storage's folder row turns one down.)
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("stream cache: can't keep songs in {}: {e}", dir.display());
        return;
    }
    // Written aside and renamed: a half-written file is never a cache hit.
    let tmp = dir.join(format!("{video_id}.bin.part"));
    if let Err(e) = std::fs::write(&tmp, &bytes) {
        log::warn!("stream cache: can't write {}: {e}", tmp.display());
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, bin(&dir, video_id)) {
        log::warn!("stream cache: can't put {} in place: {e}", video_id);
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    let m = Meta { duration_ms, loudness_db };
    match serde_json::to_vec(&m) {
        Ok(json) => {
            let _ = std::fs::write(meta(&dir, video_id), json);
        }
        Err(_) => {
            let _ = std::fs::remove_file(bin(&dir, video_id));
            return;
        }
    }
    log::debug!("stream cache: kept {video_id} ({} bytes)", bytes.len());
    evict(&dir, cap_bytes());
}

/// Apply the limit now: Settings › Storage lowering it shouldn't wait for the next song.
pub fn trim(data_dir: &Path) {
    evict(&dir(data_dir), cap_bytes());
}

/// Drop the least recently used songs until the kept ones fit `cap` (0: no limit).
fn evict(dir: &Path, cap: u64) {
    if cap == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    // The meta files carry the use order; the .bin beside each is what takes the room.
    let mut kept: Vec<(std::time::SystemTime, u64, PathBuf, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        let bin = dir.join(format!("{stem}.bin"));
        let Ok(size) = bin.metadata().map(|m| m.len()) else { continue };
        let used = path.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        kept.push((used, size, bin, path));
    }
    let mut total: u64 = kept.iter().map(|(_, size, _, _)| *size).sum();
    if total <= cap {
        return;
    }
    kept.sort_by_key(|(used, _, _, _)| *used);
    for (_, size, bin, meta) in kept {
        if total <= cap {
            break;
        }
        let _ = std::fs::remove_file(&bin);
        let _ = std::fs::remove_file(&meta);
        total = total.saturating_sub(size);
    }
}

/// The settings are global, so tests that change them (here and in `cache`) run one at
/// a time, and none of them counts another's bytes.
#[cfg(test)]
pub(crate) fn quiet() -> std::sync::MutexGuard<'static, ()> {
    static TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TESTS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ytm-rs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Point the cache at `dir` for the duration of a test (the default sits beside the
    /// test binary, which tests mustn't write into).
    fn at(dir: &Path) {
        set_prefs(Prefs { dir: dir.to_string_lossy().into_owned(), ..Prefs::default() });
    }

    #[test]
    fn a_kept_song_comes_back_whole() {
        let _quiet = quiet();
        let dir = temp_dir("stream-cache");
        at(&dir);
        put(&dir, "abc", vec![0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4], 1234, Some(-3.5));
        assert!(has(&dir, "abc"));
        let shared = get(&dir, "abc").expect("kept");
        assert_eq!(shared.total, 8);
        assert_eq!(shared.duration_ms, 1234);
        assert_eq!(shared.loudness_db, Some(-3.5));
        assert!(shared.opus);
        assert_eq!(shared.bytes().unwrap(), vec![0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4]);
        set_prefs(Prefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_kept_is_no_hit() {
        let _quiet = quiet();
        let dir = temp_dir("stream-cache-miss");
        at(&dir);
        assert!(get(&dir, "nope").is_none());
        assert!(!has(&dir, "nope"));
        set_prefs(Prefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_song_too_large_to_keep_is_not_written() {
        let _quiet = quiet();
        let dir = temp_dir("stream-cache-large");
        at(&dir);
        put(&dir, "big", vec![0u8; (MAX_SONG + 1) as usize], 0, None);
        assert!(get(&dir, "big").is_none());
        set_prefs(Prefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_default_folder_is_beside_the_exe_unless_that_cant_be_written_to() {
        let _quiet = quiet();
        let data = temp_dir("stream-cache-dir");
        let beside = data.join("installed").join(DIR);
        assert_eq!(default_dir(&data, Some(beside.clone()), true), beside);
        // A .deb's /usr/lib/ytm-rs, an AppImage's mount: nothing to keep songs in.
        assert_eq!(default_dir(&data, Some(beside.clone()), false), data.join(DIR));
        assert_eq!(default_dir(&data, None, false), data.join(DIR));
        // The folder Settings shows wins over either.
        at(&data);
        assert_eq!(dir(&data), data);
        set_prefs(Prefs::default());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_folder_takes_songs_when_a_file_can_be_written_in_it() {
        let _quiet = quiet();
        let root = temp_dir("stream-cache-writable");
        assert!(writable(&root.join("made")));
        assert!(root.join("made").is_dir());
        // A file where the folder would go: there's nothing to write in.
        let taken = root.join("taken");
        std::fs::write(&taken, b"x").unwrap();
        assert!(!writable(&taken));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn changing_the_folder_takes_the_kept_songs_along() {
        let _quiet = quiet();
        let from = temp_dir("stream-cache-from");
        let to = temp_dir("stream-cache-to");
        for (path, len) in [("a.bin", 10), ("a.json", 3), ("b.bin", 20), ("b.json", 3), ("c.bin.part", 7)] {
            std::fs::write(from.join(path), vec![0u8; len]).unwrap();
        }
        assert_eq!(migrate(&from, &to), Moved { songs: 2, failed: 0 });
        for kept in ["a.bin", "a.json", "b.bin", "b.json"] {
            assert!(to.join(kept).is_file(), "{kept}");
        }
        assert!(!to.join("c.bin.part").exists(), "a half-written song came along");
        assert!(!from.exists(), "the emptied folder is still there");
        let _ = std::fs::remove_dir_all(&to);
    }

    /// Where the new folder has the song already, the copy there is the one kept: the same
    /// song, and the old folder gets emptied all the same.
    #[test]
    fn a_song_the_new_folder_has_keeps_the_copy_there() {
        let _quiet = quiet();
        let from = temp_dir("stream-cache-dup-from");
        let to = temp_dir("stream-cache-dup-to");
        std::fs::write(from.join("a.bin"), vec![0u8; 10]).unwrap();
        std::fs::write(from.join("a.json"), b"{}").unwrap();
        std::fs::write(to.join("a.bin"), vec![0u8; 4]).unwrap();
        std::fs::write(to.join("a.json"), b"{}").unwrap();
        assert_eq!(migrate(&from, &to), Moved { songs: 1, failed: 0 });
        assert_eq!(std::fs::metadata(to.join("a.bin")).unwrap().len(), 4);
        assert!(!from.join("a.bin").exists(), "the spare copy stayed");
        let _ = std::fs::remove_dir_all(&to);
    }

    #[test]
    fn a_song_that_cant_be_moved_stays_where_it_was() {
        let _quiet = quiet();
        let root = temp_dir("stream-cache-stuck");
        let from = root.join("from");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("a.bin"), vec![0u8; 10]).unwrap();
        std::fs::write(from.join("a.json"), b"{}").unwrap();
        // A file where the new folder would go: nothing can be moved into it.
        let blocked = root.join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        assert_eq!(migrate(&from, &blocked), Moved { songs: 0, failed: 1 });
        assert!(from.join("a.bin").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }
}
