//! Local highlight cache: the notebook is downloaded once (after sign-in) and
//! reused launch to launch. Sync pushes the cache; it never scrapes Amazon,
//! so an expired session can never block a sync. Shape = the frozen internal
//! `DataFile` (fixtures sample); the cache is app data, never space data.

use std::fs;
use std::path::{Path, PathBuf};

use crate::model::DataFile;

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("kindle-cache.json")
}

/// Cached scrape result; `None` until the first successful download.
pub fn load(data_dir: &Path) -> Option<DataFile> {
    let text = fs::read_to_string(path(data_dir)).ok()?;
    match serde_json::from_str(&text) {
        Ok(data) => Some(data),
        Err(err) => {
            warn!("cache unreadable ({err}), treating as empty");
            None
        }
    }
}

/// Atomic write (temp + rename): a crash mid-download never truncates the
/// cache. Owner-only: the cache holds the user's highlight/note text.
pub fn save(data_dir: &Path, data: &DataFile) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let text = serde_json::to_string_pretty(data).map_err(std::io::Error::other)?;
    let file = path(data_dir);
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, &file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{highlight_id, Book, Highlight};

    fn sample() -> DataFile {
        DataFile {
            fetched_at: "2026-01-01T00:00:00Z".into(),
            source: DataFile::source_notebook(),
            books: vec![Book {
                asin: "B1".into(),
                title: "T".into(),
                author: "A".into(),
                cover_url: "c".into(),
                last_annotated: "d".into(),
                highlights: vec![Highlight {
                    id: highlight_id("x", "1"),
                    text: "x".into(),
                    note: String::new(),
                    location: None,
                    page: None,
                    color: None,
                }],
            }],
        }
    }

    #[test]
    fn round_trips_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("kync-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(load(&dir).is_none(), "empty before first save");
        let data = sample();
        save(&dir, &data).unwrap();
        assert_eq!(load(&dir).unwrap(), data);
        assert!(!path(&dir).with_extension("json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_cache_reads_as_empty() {
        let dir = std::env::temp_dir().join(format!("kync-cache-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(path(&dir), "{truncated").unwrap();
        assert!(load(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
