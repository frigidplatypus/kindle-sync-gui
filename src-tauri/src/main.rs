#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod amazon;
mod config;
mod model;
mod sb;

use std::path::PathBuf;
use tokio::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use amazon::Amazon;
use config::AppConfig;
use sb::SbClient;

/// Resolved app directories, set once at setup.
struct Dirs {
    config_dir: PathBuf,  // config.json
    data_dir: PathBuf,    // kindle-highlights.json (local mirror)
    local_data: PathBuf,  // amazon-profile/ (the session)
}

struct AppState {
    dirs: Dirs,
    sync_lock: tokio::sync::Mutex<()>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncReport {
    books: usize,
    highlights: usize,
    data_path: String,
    bytes: usize,
}

fn profile_dir(state: &AppState) -> PathBuf {
    AppConfig::profile_dir(&state.dirs.local_data)
}

fn client(state: &AppState) -> SbClient {
    let cfg = AppConfig::load(&state.dirs.config_dir);
    SbClient::new(&cfg.space.base_url, &cfg.space.api_key)
}

#[tauri::command]
fn load_config(state: tauri::State<'_, AppState>) -> AppConfig {
    AppConfig::load(&state.dirs.config_dir)
}

#[tauri::command]
fn save_config(state: tauri::State<'_, AppState>, config: AppConfig) -> Result<(), String> {
    // UI-owned status fields update only through sync completion; persist as-is.
    config.save(&state.dirs.config_dir)
}

#[tauri::command]
async fn sign_in(app: AppHandle) -> Result<Vec<model::Book>, String> {
    let state = app.state::<AppState>();
    Amazon::sign_in(&app, &profile_dir(&state))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn library_books(app: AppHandle) -> Result<Vec<model::Book>, String> {
    let state = app.state::<AppState>();
    Amazon::library_books(&app, &profile_dir(&state))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn test_connection(app: AppHandle) -> Result<String, String> {
    let state = app.state::<AppState>();
    let cfg = AppConfig::load(&state.dirs.config_dir);
    client(&state)
        .probe(&cfg.space.data_path)
        .await
        .map_err(|e| e.to_string())
}

/// Scrape (hidden webview) → atomic local write → ETag-conditional push.
/// `sync_lock` serializes: one scrape at a time per webview profile.
#[tauri::command]
async fn start_sync(app: AppHandle) -> Result<SyncReport, String> {
    let state = app.state::<AppState>();
    // One scrape at a time per webview profile; tokio guard keeps the
    // command future Send across awaits.
    let _guard = state.sync_lock.lock().await;
    let cfg = AppConfig::load(&state.dirs.config_dir);

    let data = Amazon::scrape_all(&app, &profile_dir(&state), &cfg.amazon.book_filter)
        .await
        .map_err(|e| e.to_string())?;

    let bytes = serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?;
    write_atomic(&state.dirs.data_dir.join("kindle-highlights.json"), &bytes)
        .map_err(|e| format!("local write failed: {e}"))?;

    client(&state)
        .push(&cfg.space.data_path, &bytes)
        .await
        .map_err(|e| e.to_string())?;

    Ok(SyncReport {
        books: data.books.len(),
        highlights: data.books.iter().map(|b| b.highlights.len()).sum(),
        data_path: cfg.space.data_path,
        bytes: bytes.len(),
    })
}

/// temp file + rename: readers never see a half-written data file.
fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let dirs = Dirs {
                config_dir: app.path().app_config_dir()?,
                data_dir: app.path().app_data_dir()?,
                local_data: app.path().app_local_data_dir()?,
            };
            std::fs::create_dir_all(&dirs.config_dir)?;
            std::fs::create_dir_all(&dirs.data_dir)?;
            app.manage(AppState {
                dirs,
                sync_lock: Mutex::new(()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            load_config,
            save_config,
            sign_in,
            library_books,
            test_connection,
            start_sync
        ])
        .run(tauri::generate_context!())
        .expect("error while running Kindle Sync");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DataFile;

    #[test]
    fn datafile_serializes_to_frozen_fixture_shape() {
        // The pushed bytes are the merge contract; keys and null-vs-empty stay put.
        let data = DataFile {
            fetched_at: "2026-01-01T00:00:00Z".into(),
            source: DataFile::source_notebook(),
            books: vec![model::Book {
                asin: "B1".into(),
                title: "T".into(),
                author: "A".into(),
                cover_url: "c".into(),
                last_annotated: "d".into(),
                highlights: vec![model::Highlight {
                    id: "h00000000_l000001".into(),
                    text: "t".into(),
                    note: String::new(),
                    location: None,
                    page: None,
                    color: None,
                }],
            }],
        };
        let json = serde_json::to_value(&data).unwrap();
        assert_eq!(json["source"], "read.amazon.com/notebook");
        let h = &json["books"][0]["highlights"][0];
        assert_eq!(h["location"], serde_json::Value::Null);
        assert_eq!(h["color"], serde_json::Value::Null);
        for key in ["fetched_at", "source", "books"] {
            assert!(json.get(key).is_some(), "{key} missing");
        }
        for key in ["asin", "title", "author", "cover_url", "last_annotated", "highlights"] {
            assert!(json["books"][0].get(key).is_some(), "{key} missing");
        }
    }

    #[test]
    fn write_atomic_round_trips_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("kync-wa-{}", std::process::id()));
        write_atomic(&dir.join("x.json"), b"hello").unwrap();
        assert_eq!(std::fs::read(dir.join("x.json")).unwrap(), b"hello");
        assert!(!dir.join("x.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
