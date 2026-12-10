use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_CACHE_FILES: usize = 25;
const MAX_CACHE_BYTES: u64 = 120 * 1024 * 1024;
const MIN_CANVAS_BYTES: u64 = 10_000;

#[derive(Clone, Debug)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    pub fn new() -> Self {
        let base = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
        Self::with_root(base.join("terlyrix"))
    }

    pub fn with_root(root: PathBuf) -> Self {
        let _ = fs::create_dir_all(root.join("canvas"));
        let _ = fs::create_dir_all(root.join("lyrics"));
        Self { root }
    }

    pub fn track_key(artist: &str, title: &str) -> String {
        let norm = format!(
            "{} - {}",
            artist.trim().to_lowercase(),
            title.trim().to_lowercase()
        );
        let mut hasher = Sha256::new();
        hasher.update(norm.as_bytes());
        let digest = hasher.finalize();
        digest[..8].iter().map(|b| format!("{:02x}", b)).collect()
    }

    pub fn canvas_dir(&self) -> PathBuf {
        self.root.join("canvas")
    }

    pub fn lyrics_dir(&self) -> PathBuf {
        self.root.join("lyrics")
    }

    pub fn canvas_path(&self, key: &str) -> PathBuf {
        self.canvas_dir().join(format!("{key}.mp4"))
    }

    pub fn art_path(&self, key: &str) -> PathBuf {
        self.canvas_dir().join(format!("{key}.jpg"))
    }

    pub fn lrc_path(&self, key: &str) -> PathBuf {
        self.lyrics_dir().join(format!("{key}.lrc"))
    }

    pub fn plain_lyrics_path(&self, key: &str) -> PathBuf {
        self.lyrics_dir().join(format!("{key}.txt"))
    }

    pub fn apple_token_path(&self) -> PathBuf {
        self.root.join("apple_token.json")
    }

    pub fn get_canvas(&self, key: &str) -> Option<PathBuf> {
        let path = self.canvas_path(key);
        if is_valid_file(&path, MIN_CANVAS_BYTES) {
            Some(path)
        } else {
            None
        }
    }

    pub fn get_art(&self, key: &str) -> Option<PathBuf> {
        let path = self.art_path(key);
        if is_valid_file(&path, 512) {
            Some(path)
        } else {
            None
        }
    }

    pub fn invalidate(&self, artist: &str, title: &str) {
        let key = Self::track_key(artist, title);
        for p in [
            self.canvas_path(&key),
            self.art_path(&key),
            self.lrc_path(&key),
            self.plain_lyrics_path(&key),
        ] {
            let _ = fs::remove_file(p);
        }
    }

    pub fn prune_canvas_cache(&self) {
        let Ok(entries) = fs::read_dir(self.canvas_dir()) else {
            return;
        };

        let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("mp4") {
                continue;
            }
            if let Ok(meta) = fs::metadata(&path) {
                if meta.is_file() {
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    files.push((path, mtime, meta.len()));
                }
            }
        }

        files.sort_by_key(|(_, mtime, _)| *mtime);
        let mut total_bytes: u64 = files.iter().map(|(_, _, sz)| *sz).sum();

        let mut idx = 0;
        while (files.len() - idx > MAX_CACHE_FILES || total_bytes > MAX_CACHE_BYTES)
            && idx < files.len()
        {
            let (ref path, _, sz) = files[idx];
            if fs::remove_file(path).is_ok() {
                total_bytes = total_bytes.saturating_sub(sz);
            }
            idx += 1;
        }
    }
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

fn is_valid_file(path: &Path, min_bytes: u64) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() >= min_bytes)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_key_normalizes_case_and_whitespace() {
        let k1 = Cache::track_key("  The Weeknd ", "Blinding Lights ");
        let k2 = Cache::track_key("the weeknd", "blinding lights");
        assert_eq!(k1, k2);
        assert_eq!(k1.len(), 16);
        assert!(k1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn invalidate_removes_track_files() {
        let tmp = std::env::temp_dir().join(format!(
            "terlyrix_cache_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let cache = Cache::with_root(tmp.clone());
        let key = Cache::track_key("Artist", "Song");

        fs::write(cache.canvas_path(&key), vec![0u8; 12_000]).unwrap();
        fs::write(cache.art_path(&key), vec![0u8; 1024]).unwrap();
        fs::write(cache.lrc_path(&key), "[00:01.00] hi").unwrap();
        fs::write(cache.plain_lyrics_path(&key), "hi").unwrap();

        assert!(cache.get_canvas(&key).is_some());
        assert!(cache.get_art(&key).is_some());

        cache.invalidate("Artist", "Song");

        assert!(cache.get_canvas(&key).is_none());
        assert!(cache.get_art(&key).is_none());
        assert!(!cache.lrc_path(&key).exists());
        assert!(!cache.plain_lyrics_path(&key).exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
