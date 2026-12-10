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

pub struct SessionCleanupGuard(Option<PathBuf>);

impl SessionCleanupGuard {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self(dir)
    }
}

impl Drop for SessionCleanupGuard {
    fn drop(&mut self) {
        if let Some(ref dir) = self.0 {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

impl Cache {
    pub fn new() -> Self {
        let base = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
        Self::with_root(base.join("terlyrix"))
    }

    pub fn ephemeral(pid: u32) -> Self {
        Self::with_root(PathBuf::from(format!("/tmp/terlyrix_session_{pid}")))
    }

    pub fn with_root(root: PathBuf) -> Self {
        let _ = fs::create_dir_all(root.join("canvas"));
        let _ = fs::create_dir_all(root.join("lyrics"));
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn library_dir() -> PathBuf {
        dirs::audio_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Music")))
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("terlyrix")
    }

    pub fn sanitize_filename(name: &str) -> String {
        name.chars()
            .map(|c| match c {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                _ => c,
            })
            .collect::<String>()
            .trim()
            .to_string()
    }

    pub fn library_stem(artist: &str, title: &str) -> String {
        let raw = if artist.trim().is_empty() {
            title.trim().to_string()
        } else {
            format!("{} - {}", artist.trim(), title.trim())
        };
        let cleaned = Self::sanitize_filename(&raw);
        if cleaned.is_empty() {
            "track".to_string()
        } else {
            cleaned
        }
    }

    pub fn save_track_assets_to_library(&self, artist: &str, title: &str) {
        let lib_dir = Self::library_dir();
        let _ = fs::create_dir_all(&lib_dir);
        let key = Self::track_key(artist, title);
        let stem = Self::library_stem(artist, title);

        let pairs = [
            (self.canvas_path(&key), lib_dir.join(format!("{stem}.mp4"))),
            (self.art_path(&key), lib_dir.join(format!("{stem}.jpg"))),
            (self.lrc_path(&key), lib_dir.join(format!("{stem}.lrc"))),
            (
                self.plain_lyrics_path(&key),
                lib_dir.join(format!("{stem}.txt")),
            ),
        ];
        for (src, dst) in pairs {
            if src.is_file() && !dst.exists() {
                let _ = fs::copy(src, dst);
            }
        }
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

    #[test]
    fn sanitize_filename_and_session_cleanup_guard() {
        assert_eq!(
            Cache::sanitize_filename("Artist / Title: \"Test\"?"),
            "Artist _ Title_ _Test__"
        );
        let tmp = std::env::temp_dir().join(format!("terlyrix_sess_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        fs::write(tmp.join("dummy.txt"), "ok").unwrap();
        assert!(tmp.exists());
        {
            let _guard = SessionCleanupGuard::new(Some(tmp.clone()));
        }
        assert!(!tmp.exists());
    }
}
