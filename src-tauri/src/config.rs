use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// App-owned config at `app_config_dir/config.json` (never the tauri store).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub space: SpaceConfig,
    pub amazon: AmazonConfig,
    pub ui: UiState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpaceConfig {
    pub base_url: String,
    pub api_key: String,
    /// Space-relative, e.g. `kindle/kindle-highlights.json`.
    /// Must NOT be dot-prefixed for SilverBullet >= 2.12.1 (dot paths refused on /.fs/).
    pub data_path: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AmazonConfig {
    /// Empty = all books; otherwise only these asins sync.
    pub book_filter: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub last_sync_at: Option<String>,
    pub last_sync_status: Option<String>,
}

impl Default for SpaceConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:3002".to_string(),
            api_key: String::new(),
            data_path: "kindle/kindle-highlights.json".to_string(),
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            space: SpaceConfig::default(),
            amazon: AmazonConfig::default(),
            ui: UiState::default(),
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
                eprintln!("config at {} unreadable ({err}), using defaults", path.display());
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
        fs::write(&path, text).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_missing_file_is_default() {
        let dir = std::env::temp_dir().join(format!("kync-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(AppConfig::load(&dir), AppConfig::default());

        let mut cfg = AppConfig::default();
        cfg.space.api_key = "silverbullet".into();
        cfg.amazon.book_filter = vec!["B0ABC12345".into()];
        cfg.save(&dir).unwrap();
        let loaded = AppConfig::load(&dir);
        assert_eq!(loaded, cfg);

        // profile dir is deterministic under local-data dir
        assert_eq!(
            AppConfig::profile_dir(Path::new("/x/local")).display().to_string(),
            "/x/local/amazon-profile"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
