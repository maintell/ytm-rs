//! Recently played songs kept on disk: replaying one, or having it come round again in
//! a queue, opens it without touching the network. Only whole files are kept, and only
//! the newest within the configured limit.
//!
//! Everything here is a cache: deleting the folder costs a re-download, nothing else.
//! Settings › Storage shows it, changes its limits and clears it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use crate::stream::Shared;

/// The folder kept songs live in, beside the exe unless a folder is set.
pub const DIR: &str = "stream_cache";

/// A song larger than this isn't kept: long mixes and whole albums in one video are
/// fetched again rather than crowding out the songs that would be replayed.
const MAX_SONG: u64 = 24 * 1024 * 1024;

const GB: u64 = 1024 * 1024 * 1024;

/// Settings › Storage: how much room kept songs may take (`cap_gb` 0: no limit), how
/// many songs ahead are fetched whole, whether liked songs are kept while nothing
/// plays, and a folder of one's own (empty: `stream_cache` beside the exe).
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
/// exe (so it sits with the app and is easy to find and delete), else the data folder.
pub fn dir(data_dir: &Path) -> PathBuf {
    let custom = PREFS.lock().unwrap().dir.trim().to_owned();
    if !custom.is_empty() {
        return PathBuf::from(custom);
    }
    match std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join(DIR))) {
        Some(p) => p,
        None => data_dir.join(DIR),
    }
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
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    // Written aside and renamed: a half-written file is never a cache hit.
    let tmp = dir.join(format!("{video_id}.bin.part"));
    if std::fs::write(&tmp, &bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, bin(&dir, video_id)).is_err() {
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
    fn the_default_folder_is_the_exe_one_and_a_set_folder_wins() {
        let _quiet = quiet();
        let data = temp_dir("stream-cache-dir");
        set_prefs(Prefs::default());
        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().join(DIR);
        assert_eq!(dir(&data), exe_dir);
        at(&data);
        assert_eq!(dir(&data), data);
        set_prefs(Prefs::default());
        let _ = std::fs::remove_dir_all(&data);
    }
}