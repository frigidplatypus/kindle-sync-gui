use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// App-owned config at `app_config_dir/config.json` (never the tauri store).
/// Wire format is camelCase, matching the UI and the README; snake_case keys
/// from earlier builds still load.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    pub space: SpaceConfig,
    pub amazon: AmazonConfig,
    pub frontmatter: FrontmatterConfig,
    pub ui: UiState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpaceConfig {
    #[serde(alias = "base_url")]
    pub base_url: String,
    #[serde(alias = "api_key")]
    pub api_key: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AmazonConfig {
    /// Empty = all books; otherwise only these asins sync.
    #[serde(alias = "book_filter")]
    pub book_filter: Vec<String>,
}

/// Front matter rendering preferences — edited in the app, never in the space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FrontmatterConfig {
    /// Page folder for book pages, e.g. `Kindle` → `Kindle/<Book>`.
    #[serde(alias = "book_folder")]
    pub book_folder: String,
    /// Dashboard page listing synced books.
    #[serde(alias = "dashboard_page")]
    pub dashboard_page: String,
    /// Page tag for book pages (SilverBullet `tags:` frontmatter), e.g.
    /// `kindle/book` → queryable as `#kindle/book`.
    #[serde(alias = "book_tag")]
    pub book_tag: String,
    /// Author pages live under this prefix, e.g. `author/` → `[[author/Name]]`.
    #[serde(alias = "author_prefix")]
    pub author_prefix: String,
    /// false → author rendered as plain quoted text, no wikilink.
    #[serde(alias = "author_as_link")]
    pub author_as_link: bool,
    /// Per-highlight tag prefix, e.g. `kindle/` → a standalone `#kindle/yellow`
    /// paragraph under each highlight block (the hashtag is indexed as a tag
    /// record, so highlights are queryable by color). Empty → no tag lines.
    #[serde(alias = "highlight_tag_prefix")]
    pub highlight_tag_prefix: String,
}

impl Default for FrontmatterConfig {
    fn default() -> Self {
        Self {
            book_folder: "Kindle".to_string(),
            dashboard_page: "Kindle".to_string(),
            book_tag: "kindle/book".to_string(),
            author_prefix: "author/".to_string(),
            author_as_link: true,
            highlight_tag_prefix: "kindle/".to_string(),
        }
    }
}

impl FrontmatterConfig {
    /// Trim slashes; reject `..` segments (path-traversal guard for the
    /// `.fs/` URL); empties fall back to defaults so paths stay valid.
    pub fn normalized(&self) -> Self {
        let clean = |s: &str, fallback: &str| -> String {
            let t = s.trim().trim_matches('/');
            if t.is_empty() {
                return fallback.to_string();
            }
            // A `..` segment would escape the space's file root when this
            // becomes part of the `/.fs/<page>.md` URL. Refuse, don't mangle.
            if t.split('/').any(|seg| seg == "..") {
                return fallback.to_string();
            }
            t.to_string()
        };
        let d = Self::default();
        Self {
            book_folder: clean(&self.book_folder, &d.book_folder),
            dashboard_page: clean(&self.dashboard_page, &d.dashboard_page),
            book_tag: if self.book_tag.trim().is_empty() {
                d.book_tag
            } else {
                self.book_tag.trim().to_string()
            },
            author_prefix: if self.author_prefix.trim().is_empty() {
                d.author_prefix
            } else if self.author_prefix.trim().ends_with('/') {
                self.author_prefix.trim().to_string()
            } else {
                format!("{}/", self.author_prefix.trim())
            },
            author_as_link: self.author_as_link,
            highlight_tag_prefix: if self.highlight_tag_prefix.trim().is_empty() {
                String::new()
            } else {
                let t = self.highlight_tag_prefix.trim().trim_matches('/');
                if t.is_empty() {
                    String::new()
                } else {
                    format!("{t}/")
                }
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UiState {
    #[serde(alias = "last_sync_at")]
    pub last_sync_at: Option<String>,
    #[serde(alias = "last_sync_status")]
    pub last_sync_status: Option<String>,
}

impl SpaceConfig {
    /// Space URL as the user typed it, canonicalized for `/.fs/` and `/.ping`:
    /// scheme defaulted, path prefix kept (e.g. `https://host/notes`), trailing
    /// slash and stray whitespace dropped.
    pub fn normalized(&self) -> Self {
        let base = self.base_url.trim().trim_end_matches('/').to_string();
        let base = if base.contains("://") {
            base
        } else if base.starts_with("localhost") {
            format!("http://{base}")
        } else {
            format!("https://{base}")
        };
        Self {
            base_url: base,
            api_key: self.api_key.trim().to_string(),
        }
    }
}

impl Default for SpaceConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:3002".to_string(),
            api_key: String::new(),
        }
    }
}

impl AppConfig {
    /// The webview profile IS the session (Amazon demands auth ≤1 h old).
    /// Fixed location, not user-configurable.
    pub fn profile_dir(app_local_data: &Path) -> PathBuf {
        app_local_data.join("amazon-profile")
    }

    pub fn config_path(app_config_dir: &Path) -> PathBuf {
        app_config_dir.join("config.json")
    }

    pub fn load(app_config_dir: &Path) -> Self {
        let path = Self::config_path(app_config_dir);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
                eprintln!(
                    "config at {} unreadable ({err}), using defaults",
                    path.display()
                );
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, app_config_dir: &Path) -> Result<(), String> {
        let path = Self::config_path(app_config_dir);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // The config holds the SilverBullet API key: owner-only, never the
        // umask default (0644 would expose the bearer token to other users).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(&path, &text).map_err(|e| e.to_string())?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        #[cfg(not(unix))]
        fs::write(&path, text).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Per-test directory: cargo runs tests on parallel threads, one shared
    /// PID-keyed dir would let them clobber each other.
    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("kync-cfg-{tag}-{}", std::process::id()))
    }

    #[test]
    fn camel_case_wire_format_matches_the_ui() {
        let json = serde_json::to_string(&AppConfig::default()).unwrap();
        for key in [
            "\"baseUrl\"",
            "\"apiKey\"",
            "\"bookFolder\"",
            "\"dashboardPage\"",
            "\"bookTag\"",
            "\"authorPrefix\"",
            "\"authorAsLink\"",
            "\"highlightTagPrefix\"",
        ] {
            assert!(json.contains(key), "{key} missing: {json}");
        }
        assert!(!json.contains("base_url"), "snake_case leaked: {json}");
    }

    #[test]
    fn legacy_snake_case_files_still_load() {
        let dir = temp_dir("legacy");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.json"),
            r#"{"space":{"base_url":"https://legacy.example","api_key":"k"},"amazon":{"book_filter":["B1"]}}"#,
        )
        .unwrap();
        let cfg = AppConfig::load(&dir);
        assert_eq!(cfg.space.base_url, "https://legacy.example");
        assert_eq!(cfg.space.api_key, "k");
        assert_eq!(cfg.amazon.book_filter, vec!["B1".to_string()]);
        assert_eq!(cfg.frontmatter, FrontmatterConfig::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_round_trip_and_missing_file_is_default() {
        let dir = temp_dir("roundtrip");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(AppConfig::load(&dir), AppConfig::default());

        let mut cfg = AppConfig::default();
        cfg.space.api_key = "silverbullet".into();
        cfg.amazon.book_filter = vec!["B0ABC12345".into()];
        cfg.frontmatter.book_tag = "kindle/scifi".into();
        cfg.frontmatter.author_as_link = false;
        cfg.save(&dir).unwrap();
        let loaded = AppConfig::load(&dir);
        assert_eq!(loaded, cfg);

        // profile dir is deterministic under local-data dir
        assert_eq!(
            AppConfig::profile_dir(Path::new("/x/local"))
                .display()
                .to_string(),
            "/x/local/amazon-profile"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn frontmatter_preferences_canonicalize() {
        let d = FrontmatterConfig::default().normalized();
        assert_eq!(d.book_folder, "Kindle");
        let messy = FrontmatterConfig {
            book_folder: " /Library/ ".into(),
            dashboard_page: String::new(),
            book_tag: " tag ".into(),
            author_prefix: "people".into(),
            author_as_link: false,
            highlight_tag_prefix: " colors ".into(),
        }
        .normalized();
        assert_eq!(messy.book_folder, "Library");
        assert_eq!(messy.dashboard_page, "Kindle", "empty falls back");
        assert_eq!(messy.book_tag, "tag");
        assert_eq!(messy.author_prefix, "people/", "slash enforced for links");
        assert!(!messy.author_as_link);
        assert_eq!(messy.highlight_tag_prefix, "colors/", "slash enforced");
        let empty = FrontmatterConfig {
            highlight_tag_prefix: "   ".into(),
            ..FrontmatterConfig::default()
        }
        .normalized();
        assert_eq!(empty.highlight_tag_prefix, "", "empty disables color tags");
    }

    #[test]
    fn space_url_canonicalizes() {
        let n = |u: &str| {
            SpaceConfig {
                base_url: u.into(),
                api_key: "k".into(),
            }
            .normalized()
        };
        assert_eq!(
            n("https://notes.fluffy-rooster.ts.net/notes/").base_url,
            "https://notes.fluffy-rooster.ts.net/notes"
        );
        assert_eq!(
            n("notes.fluffy-rooster.ts.net/notes").base_url,
            "https://notes.fluffy-rooster.ts.net/notes"
        );
        assert_eq!(n("localhost:3002").base_url, "http://localhost:3002");
        assert_eq!(
            n("  http://localhost:3002  ").base_url,
            "http://localhost:3002"
        );
    }

    #[test]
    fn path_traversal_segments_are_rejected() {
        let c = FrontmatterConfig {
            book_folder: "../../etc".into(),
            dashboard_page: "Kindle/../../secret".into(),
            ..FrontmatterConfig::default()
        }
        .normalized();
        assert_eq!(c.book_folder, "Kindle", ".. falls back to default");
        assert_eq!(c.dashboard_page, "Kindle", ".. falls back to default");
        // Legitimate nested paths still pass.
        let ok = FrontmatterConfig {
            book_folder: "Library/Books".into(),
            ..FrontmatterConfig::default()
        }
        .normalized();
        assert_eq!(ok.book_folder, "Library/Books");
    }

    #[cfg(unix)]
    #[test]
    fn saved_config_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("perms");
        let _ = fs::remove_dir_all(&dir);
        AppConfig::default().save(&dir).unwrap();
        let mode = fs::metadata(dir.join("config.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "config.json must not be world-readable");
        let _ = fs::remove_dir_all(&dir);
    }
}
