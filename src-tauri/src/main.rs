#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod log;
mod amazon;
mod cache;
mod config;
mod model;
mod pages;
mod sb;

use std::path::PathBuf;
use tokio::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use amazon::Amazon;
use config::AppConfig;
use pages::{book_page_name, render_book_page, render_dashboard};
use sb::SbClient;

/// Resolved app directories, set once at setup.
struct Dirs {
    config_dir: PathBuf, // config.json
    pages_dir: PathBuf,  // mirror of the pushed pages (app_data_dir/pages)
    data_dir: PathBuf,   // kindle-cache.json (downloaded highlights)
    local_data: PathBuf, // amazon-profile/ (the session)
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
    pages: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CheckReport {
    books: usize,
    up_to_date: usize,
    missing_pages: Vec<String>,
    behind_pages: Vec<String>,
    stale_pages: Vec<String>,
}

/// Read every book page from the space and compare its `[id: …]` anchors
/// against the local cache: `missing` = page absent (never synced),
/// `behind` = cache has highlights the page lacks (sync would add them),
/// `stale` = page's `last_synced` older than the cache's `fetched_at`
/// (page predates the latest download). Read-only; no writes.
#[tauri::command]
async fn check_up_to_date(app: AppHandle) -> Result<CheckReport, String> {
    let state = app.state::<AppState>();
    let _guard = state.sync_lock.lock().await;
    let cfg = AppConfig::load(&state.dirs.config_dir);
    let data = cache::load(&state.dirs.data_dir)
        .ok_or_else(|| "no cached data yet — sign in or refresh first".to_string())?;
    let fm = cfg.frontmatter.normalized();
    let client = client(&state);
    let mut missing = Vec::new();
    let mut behind = Vec::new();
    let mut stale = Vec::new();
    let mut up_to_date = 0;
    for book in &data.books {
        let base = book_page_name(book, None, &fm);
        let Some(text) = sb::read_page(&client, &base)
            .await
            .map_err(|e| format!("{base}: {e}"))?
        else {
            missing.push(book.title.clone());
            continue;
        };
        let page_ids: std::collections::HashSet<String> =
            pages::page_ids(&text).into_iter().collect();
        let missing_ids = book
            .highlights
            .iter()
            .filter(|h| !page_ids.contains(&h.id))
            .count();
        if missing_ids > 0 {
            behind.push(format!("{} (+{missing_ids} highlights)", book.title));
            continue;
        }
        let synced = pages::fm_field(pages::frontmatter(&text), "last_synced");
        match synced.as_deref() {
            Some(s) if s < data.fetched_at.as_str() => stale.push(book.title.clone()),
            _ => up_to_date += 1,
        }
    }
    let report = CheckReport {
        books: data.books.len(),
        up_to_date,
        missing_pages: missing,
        behind_pages: behind,
        stale_pages: stale,
    };
    info!(
        "check: {} books, {} up to date, {} missing, {} behind, {} stale",
        report.books,
        report.up_to_date,
        report.missing_pages.len(),
        report.behind_pages.len(),
        report.stale_pages.len()
    );
    Ok(report)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheSnapshot {
    fetched_at: String,
    books: Vec<BookBrief>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BookBrief {
    asin: String,
    title: String,
}

fn profile_dir(state: &AppState) -> PathBuf {
    AppConfig::profile_dir(&state.dirs.local_data)
}

fn client(state: &AppState) -> SbClient {
    let cfg = AppConfig::load(&state.dirs.config_dir).space.normalized();
    SbClient::new(&cfg.base_url, &cfg.api_key)
}

#[tauri::command]
fn load_config(state: tauri::State<'_, AppState>) -> AppConfig {
    AppConfig::load(&state.dirs.config_dir)
}

#[tauri::command]
fn save_config(state: tauri::State<'_, AppState>, config: AppConfig) -> Result<(), String> {
    // Space URL and frontmatter preferences stored canonicalized; UI-owned
    // status fields update only through sync completion, rest persists as-is.
    let mut config = config;
    config.space = config.space.normalized();
    config.frontmatter = config.frontmatter.normalized();
    let result = config.save(&state.dirs.config_dir);
    if result.is_ok() {
        debug!(
            "config saved: space={}, folder={}",
            config.space.base_url, config.frontmatter.book_folder
        );
    }
    result
}

/// Sign in (visible window) → harvest → local cache. The cache is what
/// Sync pushes, launch to launch; an expired session can never block a sync.
/// The window stays visible through the scrape: WebKitGTK defers JS in
/// hidden windows, so a hidden second navigation never completes.
#[tauri::command]
async fn sign_in(app: AppHandle) -> Result<CacheSnapshot, String> {
    let state = app.state::<AppState>();
    info!("sign-in: opening Amazon window");
    let data = Amazon::sign_in(&app, &profile_dir(&state))
        .await
        .map_err(|e| {
            error!("sign-in failed: {e}");
            e.to_string()
        })?;
    cache_data(&state, data)
}

fn snapshot_of(data: &model::DataFile) -> CacheSnapshot {
    CacheSnapshot {
        fetched_at: data.fetched_at.clone(),
        books: data
            .books
            .iter()
            .map(|b| BookBrief {
                asin: b.asin.clone(),
                title: b.title.clone(),
            })
            .collect(),
    }
}

fn cache_data(state: &AppState, data: model::DataFile) -> Result<CacheSnapshot, String> {
    let snapshot = snapshot_of(&data);
    cache::save(&state.dirs.data_dir, &data).map_err(|e| e.to_string())?;
    info!(
        "cached {} books ({})",
        snapshot.books.len(),
        snapshot.fetched_at
    );
    Ok(snapshot)
}

#[tauri::command]
fn cache_state(state: tauri::State<'_, AppState>) -> Option<CacheSnapshot> {
    let snapshot = cache::load(&state.dirs.data_dir).as_ref().map(snapshot_of);
    match &snapshot {
        Some(s) => info!(
            "cache_state: serving {} books ({}), no Amazon",
            s.books.len(),
            s.fetched_at
        ),
        None => warn!("cache_state: empty — no download yet"),
    }
    snapshot
}

/// Explicit re-download (visible window, then hidden) → replace the cache.
/// Never inside Sync, never on a timer.
#[tauri::command]
async fn refresh_data(app: AppHandle) -> Result<CacheSnapshot, String> {
    let state = app.state::<AppState>();
    let _guard = state.sync_lock.lock().await;
    info!("refresh: scraping notebook");
    let data = Amazon::scrape_all(&app, &profile_dir(&state))
        .await
        .map_err(|e| {
            error!("refresh failed: {e}");
            e.to_string()
        })?;
    cache_data(&state, data)
}

#[tauri::command]
async fn test_connection(app: AppHandle) -> Result<String, String> {
    let state = app.state::<AppState>();
    let folder = AppConfig::load(&state.dirs.config_dir)
        .frontmatter
        .normalized()
        .book_folder;
    client(&state)
        .probe(&format!("{folder}/probe"))
        .await
        .map_err(|e| e.to_string())
}

/// Push the cached highlights to SilverBullet: render → merge with the live
/// page → ETag-conditional PUT. `sync_lock` keeps it off a concurrent
/// download; Amazon is never contacted here.
#[tauri::command]
async fn start_sync(app: AppHandle) -> Result<SyncReport, String> {
    let state = app.state::<AppState>();
    let _guard = state.sync_lock.lock().await;
    let cfg = AppConfig::load(&state.dirs.config_dir);
    let data = cache::load(&state.dirs.data_dir)
        .ok_or_else(|| "no cached data yet — sign in or refresh first".to_string())?;
    let total = data.books.len();
    let data = if cfg.amazon.book_filter.is_empty() {
        data
    } else {
        let mut filtered = data;
        filtered
            .books
            .retain(|b| cfg.amazon.book_filter.contains(&b.asin));
        if filtered.books.is_empty() {
            return Err("no cached books match the configured filter".into());
        }
        filtered
    };
    info!(
        "sync: pushing {} of {} cached books to {}",
        data.books.len(),
        total,
        cfg.space.base_url
    );
    debug!(
        "sync: cache fetched_at={}, filter={:?}",
        data.fetched_at, cfg.amazon.book_filter
    );

    // Render locally (preferences decide folder, author links), merge
    // against the live page, conditional-PUT per page; the merge re-runs on
    // fresh text if the PUT hits a 412.
    let client = client(&state);
    let fm = cfg.frontmatter.normalized();
    let mut pages = 0;
    for book in &data.books {
        let base = book_page_name(book, None, &fm);
        let existing = sb::read_page(&client, &base)
            .await
            .map_err(|e| e.to_string())?;
        let name = book_page_name(book, existing.as_deref(), &fm);
        let final_text = client
            .sync_page(&name, |current| {
                render_book_page(book, &data.fetched_at, current, &fm)
            })
            .await
            .map_err(|e| e.to_string())?;
        mirror(&state.dirs.pages_dir, &name, &final_text).map_err(|e| e.to_string())?;
        debug!("sync: pushed {name} ({} bytes)", final_text.len());
        pages += 1;
    }
    let dashboard = client
        .sync_page(&fm.dashboard_page, |current| {
            render_dashboard(&data, current, &fm)
        })
        .await
        .map_err(|e| e.to_string())?;
    mirror(&state.dirs.pages_dir, &fm.dashboard_page, &dashboard).map_err(|e| e.to_string())?;
    debug!(
        "sync: pushed {} ({} bytes)",
        fm.dashboard_page,
        dashboard.len()
    );
    pages += 1;

    let report = SyncReport {
        books: data.books.len(),
        highlights: data.books.iter().map(|b| b.highlights.len()).sum(),
        pages,
    };
    info!(
        "sync ok: {} books, {} highlights, {} pages",
        report.books, report.highlights, report.pages
    );
    Ok(report)
}

/// Off-by-default local mirror of pushed pages; the space is the source of
/// truth (merges read it back). temp+rename so readers never see half a file.
fn mirror(pages_dir: &std::path::Path, page: &str, text: &str) -> std::io::Result<()> {
    let path = pages_dir.join(format!("{page}.md"));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "kindle-sync-gui — desktop Kindle notebook → SilverBullet sync.\n\
             \n\
             GUI app; no runtime arguments. Launch diagnostics on stderr when\n\
             KYNC_VERBOSE=1 (or -v): embedded frontend assets, config/data/\n\
             session-profile paths. Blank window on NixOS/Wayland:\n\
             WEBKIT_DISABLE_COMPOSITING_MODE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1\n\
             (devShell exports both)."
        );
        return;
    }

    // CLI launch debugging: `nix run .` / packaged binary print their boot
    // state to stderr; a GUI-only failure ("asset not found: index.html")
    // then self-diagnoses instead of showing a blank webview.
    let verbose =
        std::env::var("KYNC_VERBOSE").is_ok() || args.iter().any(|a| a == "-v" || a == "--verbose");
    let log = |msg: String| eprintln!("[kindle-sync-gui] {msg}");
    let context = tauri::generate_context!();
    if verbose {
        let assets = context.assets();
        let count = assets.iter().count();
        match assets
            .iter()
            .find(|(key, _)| key.ends_with("index.html"))
            .map(|(_, bytes)| bytes.len())
        {
            Some(len) => log(format!(
                "frontend ok: {count} embedded assets, entry index.html = {len} B"
            )),
            None => log(format!(
                "frontend BROKEN: index.html not embedded ({count} assets). \
                 nix builds copy dist/ into src-tauri/ preBuild (flake.nix) — \
                 dist was empty; rebuild with `nix build`"
            )),
        }
    }

    tauri::Builder::default()
        .setup(move |app| {
            let dirs = Dirs {
                config_dir: app.path().app_config_dir()?,
                pages_dir: app.path().app_data_dir()?.join("pages"),
                data_dir: app.path().app_data_dir()?,
                local_data: app.path().app_local_data_dir()?,
            };
            std::fs::create_dir_all(&dirs.config_dir)?;
            std::fs::create_dir_all(&dirs.pages_dir)?;
            std::fs::create_dir_all(&dirs.data_dir)?;
            if verbose {
                log(format!("config dir  {}", dirs.config_dir.display()));
                log(format!("data dir    {}", dirs.data_dir.display()));
                log(format!(
                    "pages dir   {} (pushed page mirror)",
                    dirs.pages_dir.display()
                ));
                log(format!(
                    "session dir {} (Amazon login profile)",
                    AppConfig::profile_dir(&dirs.local_data).display()
                ));
            }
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
            cache_state,
            refresh_data,
            test_connection,
            start_sync,
            check_up_to_date
        ])
        .run(context)
        .expect("error while running Kindle Sync");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_round_trips_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("kync-mirror-{}", std::process::id()));
        mirror(&dir, "Kindle/Book", "page text").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("Kindle/Book.md")).unwrap(),
            "page text"
        );
        assert!(!dir.join("Kindle/Book.md.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
