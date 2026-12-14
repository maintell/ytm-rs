//! Recently played songs kept on disk: replaying one, or having it come round again in
//! a queue, opens it without touching the network. Only whole files are kept, and only
//! the newest within `CAP`: a song heard once is what gets played again.
//!
//! Everything here is a cache: deleting the folder costs a re-download, nothing else.
//! Settings › Storage clears it (see `cache`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::stream::Shared;

/// The folder in the data folder. `cache` clears it with the rest.
pub const DIR: &str = "stream_cache";

/// Bytes of songs kept. About an hour of listening at 140 kbps, or 60-70 songs.
const CAP: u64 = 300 * 1024 * 1024;

/// A song larger than this isn't kept: long mixes and whole albums in one video are
/// fetched again rather than crowding out the songs that would be replayed.
const MAX_SONG: u64 = 24 * 1024 * 1024;

/// What a kept song needs to be played again: the file itself is the audio.
#[derive(serde::Serialize, serde::Deserialize)]
struct Meta {
    duration_ms: u64,
    loudness_db: Option<f32>,
}

fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join(DIR)
}

fn bin(data_dir: &Path, video_id: &str) -> PathBuf {
    dir(data_dir).join(format!("{video_id}.bin"))
}

fn meta(data_dir: &Path, video_id: &str) -> PathBuf {
    dir(data_dir).join(format!("{video_id}.json"))
}

/// A kept song, ready to play; `None` when it isn't kept (or can't be read).
///
/// A hit counts as a use: the meta file is written again, which is what the eviction
/// order reads (nothing else would touch a file that is only read).
pub fn get(data_dir: &Path, video_id: &str) -> Option<Arc<Shared>> {
    let raw = std::fs::read(meta(data_dir, video_id)).ok()?;
    let parsed: Meta = serde_json::from_slice(&raw).ok()?;
    let bytes = std::fs::read(bin(data_dir, video_id)).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let _ = std::fs::write(meta(data_dir, video_id), &raw);
    log::debug!("stream cache: {video_id} ({} bytes)", bytes.len());
    Some(Shared::from_bytes(bytes, parsed.duration_ms, parsed.loudness_db))
}

/// Keep a finished stream for the next play, then drop the oldest kept songs past `CAP`.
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
    if std::fs::rename(&tmp, bin(data_dir, video_id)).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    let m = Meta { duration_ms, loudness_db };
    match serde_json::to_vec(&m) {
        Ok(json) => {
            let _ = std::fs::write(meta(data_dir, video_id), json);
        }
        Err(_) => {
            let _ = std::fs::remove_file(bin(data_dir, video_id));
            return;
        }
    }
    log::debug!("stream cache: kept {video_id} ({} bytes)", bytes.len());
    evict(data_dir);
}

/// Drop the least recently used songs until the kept ones fit `CAP`.
fn evict(data_dir: &Path) {
    let dir = dir(data_dir);
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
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
    if total <= CAP {
        return;
    }
    kept.sort_by_key(|(used, _, _, _)| *used);
    for (_, size, bin, meta) in kept {
        if total <= CAP {
            break;
        }
        let _ = std::fs::remove_file(&bin);
        let _ = std::fs::remove_file(&meta);
        total = total.saturating_sub(size);
    }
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

    #[test]
    fn a_kept_song_comes_back_whole() {
        let dir = temp_dir("stream-cache");
        put(&dir, "abc", vec![0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4], 1234, Some(-3.5));
        let shared = get(&dir, "abc").expect("kept");
        assert_eq!(shared.total, 8);
        assert_eq!(shared.duration_ms, 1234);
        assert_eq!(shared.loudness_db, Some(-3.5));
        assert!(shared.opus);
        assert_eq!(shared.bytes().unwrap(), vec![0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_kept_is_no_hit() {
        let dir = temp_dir("stream-cache-miss");
        assert!(get(&dir, "nope").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_song_too_large_to_keep_is_not_written() {
        let dir = temp_dir("stream-cache-large");
        put(&dir, "big", vec![0u8; (MAX_SONG + 1) as usize], 0, None);
        assert!(get(&dir, "big").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}