//! Hidden WebKitGTK webview: login happens visible, scraping happens hidden.
//! The webview profile (`data_directory`) IS the session — Amazon notebook
//! demands auth ≤1 h old and re-auth is captcha/webauthn gated, so there is
//! no cookie-jar path. All DOM reads go through `eval_with_callback` running
//! one self-catching JS function; exceptions must be caught inside the JS
//! because `eval_with_callback` swallows them.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use serde::Deserialize;
use tauri::{Manager, AppHandle, Url, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::oneshot;

use crate::model::{highlight_id, Book, DataFile, Highlight};

pub const WINDOW_LABEL: &str = "amazon";
pub const NOTEBOOK_URL: &str = "https://read.amazon.com/notebook";

/// Mirrors predecessor `fetcher/kindle_fetch_highlights.py` SELECTORS (31-52).
/// Single place to update on Amazon DOM drift; drift fails loud, never truncates.
mod sel {
    pub const LIBRARY_BOOK: &str = ".kp-notebook-library-each-book";
    pub const BOOK_TITLE: &str = "h2.kp-notebook-searchable";
    pub const BOOK_AUTHOR: &str = "p.kp-notebook-searchable";
    pub const BOOK_COVER: &str = ".kp-notebook-cover-image";
    pub const ANNOTATED_DATE: &str = "input[id^='kp-notebook-annotated-date']";
    pub const CONTENT_LIMIT_STATE: &str = ".kp-notebook-content-limit-state";
    pub const NEXT_PAGE_TOKEN: &str = ".kp-notebook-annotations-next-page-start";
    pub const HIGHLIGHT_ROW: &str = ".a-row.a-spacing-base";
    pub const HIGHLIGHT_TEXT: &str = "#highlight";
    pub const NOTE: &str = "#note";
    pub const LOCATION: &str = "#kp-annotation-location";
    pub const NOTE_HEADER: &str = "#annotationNoteHeader";
    pub const HIGHLIGHT_COLOR: &str = ".kp-notebook-highlight";
}

/// Ready selectors: library grid OR highlight rows (book page).
const READY_PROBE: &str = ".kp-notebook-library-each-book, .kp-notebook-highlight-row";

const EVAL_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const NAV_THROTTLE: Duration = Duration::from_millis(500);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
const PAGE_TIMEOUT: Duration = Duration::from_secs(60);


pub enum ScrapeError {
    Auth,
    Drift(String),
    Driver(String),
}

impl std::fmt::Display for ScrapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScrapeError::Auth => write!(f, "Amazon session expired — sign in again"),
            ScrapeError::Drift(d) => write!(f, "Kindle notebook DOM changed, sync aborted: {d}"),
            ScrapeError::Driver(d) => write!(f, "webview driver failure: {d}"),
        }
    }
}

// ---------------------------------------------------------------------------
// JS payload shapes (returned via eval_with_callback as JSON strings)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ReadyResult {
    ok: bool,
    #[serde(default)]
    err: String,
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    url: String,
}

#[derive(Debug, Deserialize)]
struct LibraryResult {
    ok: bool,
    #[serde(default)]
    err: String,
    #[serde(default)]
    books: Vec<JsBook>,
}

#[derive(Debug, Deserialize)]
struct JsBook {
    #[serde(default)]
    asin: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    cover_url: String,
    #[serde(default)]
    last_annotated: String,
}

#[derive(Debug, Deserialize)]
struct RowsResult {
    ok: bool,
    #[serde(default)]
    err: String,
    #[serde(default)]
    rows: Vec<JsRow>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    url: String,
}

#[derive(Debug, Deserialize)]
struct JsRow {
    #[serde(default)]
    text: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    location: String,
    #[serde(default)]
    page: String,
    #[serde(default)]
    color: String,
    seq: usize,
}

/// The library-page extractor. Selectors are compiled in from `sel` consts.
/// Must self-catch: `eval_with_callback` swallows page exceptions.
pub fn library_script() -> String {
    static JS: LazyLock<String> = LazyLock::new(|| {
        format!(
            r#"(function(){{
  try {{
    var txt = function(el) {{ return el && el.textContent ? el.textContent.replace(/\s+/g,' ').trim() : ''; }};
    var books = [];
    var els = document.querySelectorAll({LIBRARY_BOOK:?});
    for (var i = 0; i < els.length; i++) {{
      var el = els[i];
      var t = el.querySelector({BOOK_TITLE:?});
      if (!t) continue;
      var a = el.querySelector({BOOK_AUTHOR:?});
      var c = el.querySelector({BOOK_COVER:?});
      var d = el.querySelector({ANNOTATED_DATE:?});
      books.push({{
        asin: el.getAttribute('id') || '',
        title: txt(t),
        author: (a ? txt(a) : '').replace(/^.*?:\s*/, ''),
        cover_url: (c && c.getAttribute('src') ? c.getAttribute('src') : '').replace(/\._S[XY]\d+_/g, '._SX1024_'),
        last_annotated: d && d.value ? d.value : ''
      }});
    }}
    return {{ ok: true, url: location.href, ready: els.length > 0, books: books }};
  }} catch (e) {{
    return {{ ok: false, err: String(e), url: location.href, ready: false, books: [] }};
  }}
}})()"#,
            LIBRARY_BOOK = sel::LIBRARY_BOOK,
            BOOK_TITLE = sel::BOOK_TITLE,
            BOOK_AUTHOR = sel::BOOK_AUTHOR,
            BOOK_COVER = sel::BOOK_COVER,
            ANNOTATED_DATE = sel::ANNOTATED_DATE,
        )
    });
    JS.clone()
}

/// Highlight-rows extractor for one book page. Raw fields only; ids are
/// computed in Rust (`highlight_id` is the tested merge contract).
pub fn highlights_script() -> String {
    static JS: LazyLock<String> = LazyLock::new(|| {
        format!(
            r#"(function(){{
  try {{
    var txt = function(el) {{ return el && el.textContent ? el.textContent.replace(/\s+/g,' ').trim() : ''; }};
    var noteText = function(el) {{
      if (!el) return '';
      var h = el.innerHTML.replace(/<br\s*\/?>/gi, '\n').replace(/<[^>]*>/g, '');
      return h.split('\n').map(function(l) {{ return l.trim(); }}).filter(Boolean).join('\n').trim();
    }};
    var rows = [], kept = 0;
    var els = document.querySelectorAll({HIGHLIGHT_ROW:?});
    for (var i = 0; i < els.length; i++) {{
      var row = els[i];
      var text = txt(row.querySelector({HIGHLIGHT_TEXT:?}));
      var note = noteText(row.querySelector({NOTE:?}));
      if (!text && !note) continue;
      var loc = row.querySelector({LOCATION:?});
      var header = txt(row.querySelector({NOTE_HEADER:?}));
      var nums = header.match(/\d+/g) || [];
      var colorEl = row.querySelector({HIGHLIGHT_COLOR:?});
      var cls = colorEl ? (colorEl.className || '') : '';
      var cm = String(cls).match(/kp-notebook-highlight-(\w+)/);
      rows.push({{ text: text, note: note, location: loc && loc.value ? loc.value : '', page: nums.length ? nums[nums.length-1] : '', color: cm ? cm[1] : '', seq: kept }});
      kept++;
    }}
    var st = document.querySelector({CONTENT_LIMIT_STATE:?});
    var tk = document.querySelector({NEXT_PAGE_TOKEN:?});
    return {{
      ok: true, url: location.href, rows: rows,
      state: st && st.value ? st.value : '',
      token: tk && tk.value ? tk.value : ''
    }};
  }} catch (e) {{
    return {{ ok: false, err: String(e), url: location.href, rows: [], state: '', token: '' }};
  }}
}})()"#,
            HIGHLIGHT_ROW = sel::HIGHLIGHT_ROW,
            HIGHLIGHT_TEXT = sel::HIGHLIGHT_TEXT,
            NOTE = sel::NOTE,
            LOCATION = sel::LOCATION,
            NOTE_HEADER = sel::NOTE_HEADER,
            HIGHLIGHT_COLOR = sel::HIGHLIGHT_COLOR,
            CONTENT_LIMIT_STATE = sel::CONTENT_LIMIT_STATE,
            NEXT_PAGE_TOKEN = sel::NEXT_PAGE_TOKEN,
        )
    });
    JS.clone()
}

fn ready_script() -> String {
    format!(
        r#"(function(){{
  try {{
    return {{ ok: true, url: location.href, ready: document.querySelectorAll({READY:?}).length > 0 }};
  }} catch (e) {{
    return {{ ok: false, err: String(e), url: location.href, ready: false }};
  }}
}})()"#,
        READY = READY_PROBE
    )
    .into()
}

fn signed_out(url: &str) -> bool {
    url.contains("/ap/signin") || url.contains("/ap/cvf") || url.contains("/ap/mwa")
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

pub struct Amazon;

impl Amazon {
    /// Create (or fetch) the hidden amazon webview with the persistent profile.
    pub fn window(app: &AppHandle, profile_dir: &std::path::Path) -> Result<tauri::WebviewWindow, ScrapeError> {
        if let Some(w) = app.get_webview_window(WINDOW_LABEL) {
            return Ok(w);
        }
        std::fs::create_dir_all(profile_dir).map_err(|e| ScrapeError::Driver(e.to_string()))?;
        let start: Url = NOTEBOOK_URL.parse().expect("static url");
        WebviewWindowBuilder::new(app, WINDOW_LABEL, WebviewUrl::External(start))
            .title("Amazon Kindle")
            .visible(false)
            .data_directory(profile_dir.to_path_buf())
            .build()
            .map_err(|e| ScrapeError::Driver(e.to_string()))
    }

    /// Eval JS and await the JSON-stringified result (eval_with_callback is
    /// fire-and-forget; the oneshot is our join).
    async fn eval_json<T: serde::de::DeserializeOwned>(
        win: &tauri::WebviewWindow,
        js: &str,
    ) -> Result<T, ScrapeError> {
        let (tx, rx) = oneshot::channel::<String>();
        let tx = std::sync::Mutex::new(Some(tx));
        let js = js.to_string();
        win.eval_with_callback(js, move |result: String| {
            if let Some(tx) = tx.lock().unwrap().take() {
                let _ = tx.send(result);
            }
        })
        .map_err(|e| ScrapeError::Driver(e.to_string()))?;
        let raw = tokio::time::timeout(EVAL_TIMEOUT, rx)
            .await
            .map_err(|_| ScrapeError::Driver("eval timed out".into()))?
            .map_err(|_| ScrapeError::Driver("eval callback dropped".into()))?;
        serde_json::from_str(&raw).map_err(|e| ScrapeError::Driver(format!("bad eval payload {e}: {raw}")))
    }

    /// Navigate, then poll the ready selector every `POLL_INTERVAL` until it
    /// resolves or `deadline` elapses. Login is human-paced → long deadline.
    async fn navigate_and_wait(
        win: &tauri::WebviewWindow,
        url: Url,
        deadline: Duration,
    ) -> Result<(), ScrapeError> {
        win.navigate(url).map_err(|e| ScrapeError::Driver(e.to_string()))?;
        let started = std::time::Instant::now();
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let r: ReadyResult = Self::eval_json(win, &ready_script()).await?;
            if !r.ok {
                return Err(ScrapeError::Drift(format!("ready probe error: {}", r.err)));
            }
            if signed_out(&r.url) {
                return Err(ScrapeError::Auth);
            }
            if r.ready {
                return Ok(());
            }
            if started.elapsed() > deadline {
                return Err(ScrapeError::Drift("page never reached ready state (DOM drift or timeout)".into()));
            }
        }
    }

    /// Login: show the webview, wait for the human, verify library, hide.
    /// Returns the book list (also used as the sign-in success proof).
    pub async fn sign_in(app: &AppHandle, profile_dir: &std::path::Path) -> Result<Vec<Book>, ScrapeError> {
        let win = Self::window(app, profile_dir)?;
        let start: Url = NOTEBOOK_URL.parse().expect("static url");
        // Fresh notebook load: if the profile session is alive this lands on
        // the library directly; otherwise the human signs in.
        win.navigate(start).map_err(|e| ScrapeError::Driver(e.to_string()))?;
        win.show().map_err(|e| ScrapeError::Driver(e.to_string()))?;
        win.set_focus().map_err(|e| ScrapeError::Driver(e.to_string()))?;

        let books = match Self::wait_library(&win, LOGIN_TIMEOUT).await {
            Ok(books) => books,
            Err(err) => {
                win.hide().map_err(|e| ScrapeError::Driver(e.to_string()))?;
                return Err(err);
            }
        };
        win.hide().map_err(|e| ScrapeError::Driver(e.to_string()))?;
        Ok(books)
    }

    /// Library already loaded (profile session alive) → read books without
    /// showing the window.
    pub async fn library_books(app: &AppHandle, profile_dir: &std::path::Path) -> Result<Vec<Book>, ScrapeError> {
        let win = Self::window(app, profile_dir)?;
        let r: ReadyResult = Self::eval_json(&win, &ready_script()).await?;
        if signed_out(&r.url) {
            return Err(ScrapeError::Auth);
        }
        if !r.ready {
            // Only scrape once a ready document is up; never mid-navigation.
            let current = win.url().map_err(|e| ScrapeError::Driver(e.to_string()))?;
            Self::navigate_and_wait(&win, current, PAGE_TIMEOUT).await?;
        }
        Self::scrape_library(&win).await
    }

    async fn wait_library(win: &tauri::WebviewWindow, deadline: Duration) -> Result<Vec<Book>, ScrapeError> {
        let started = std::time::Instant::now();
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let r: ReadyResult = Self::eval_json(win, &ready_script()).await?;
            if r.ok && r.ready {
                return Self::scrape_library(win).await;
            }
            if started.elapsed() > deadline {
                return Err(ScrapeError::Auth); // human never finished sign-in
            }
        }
    }

    async fn scrape_library(win: &tauri::WebviewWindow) -> Result<Vec<Book>, ScrapeError> {
        let result: LibraryResult = Self::eval_json(win, &library_script()).await?;
        if !result.ok {
            return Err(ScrapeError::Drift(format!("library extract error: {}", result.err)));
        }
        if result.books.is_empty() {
            return Err(ScrapeError::Drift("no books in library (DOM drift?)".into()));
        }
        Ok(result
            .books
            .into_iter()
            .map(|b| Book {
                asin: b.asin,
                title: b.title,
                author: b.author,
                cover_url: b.cover_url,
                last_annotated: b.last_annotated,
                highlights: vec![],
            })
            .collect())
    }

    fn book_url(asin: &str, state: &str, token: &str) -> Url {
        format!(
            "{NOTEBOOK_URL}?asin={}&contentLimitState={}&token={}",
            urlencoding(asin),
            urlencoding(state),
            urlencoding(token)
        )
        .parse()
        .expect("assembled url")
    }

    /// All highlights of one book, following pagination. Stops only when the
    /// next-page token is empty — truncation here is a loud failure.
    async fn scrape_book(win: &tauri::WebviewWindow, asin: &str) -> Result<Vec<Highlight>, ScrapeError> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<Highlight> = Vec::new();
        let (mut state, mut token) = (String::new(), String::new());
        loop {
            Self::navigate_and_wait(win, Self::book_url(asin, &state, &token), PAGE_TIMEOUT).await?;
            let page: RowsResult = Self::eval_json(win, &highlights_script()).await?;
            if !page.ok {
                return Err(ScrapeError::Drift(format!("row extract error: {}", page.err)));
            }
            if signed_out(&page.url) {
                return Err(ScrapeError::Auth);
            }
            for row in page.rows {
                let position = if !row.location.is_empty() {
                    row.location.clone()
                } else if !row.page.is_empty() {
                    row.page.clone()
                } else {
                    format!("{:06}", row.seq + 1)
                };
                let id = highlight_id(&row.text, &position);
                if !seen.insert(id.clone()) {
                    continue;
                }
                out.push(Highlight {
                    id,
                    text: row.text,
                    note: row.note,
                    location: opt(row.location),
                    page: opt(row.page),
                    color: opt(row.color),
                });
            }
            if page.token.is_empty() {
                break;
            }
            (state, token) = (page.state, page.token);
            tokio::time::sleep(NAV_THROTTLE).await;
        }
        Ok(out)
    }

    /// Full sync scrape: library → per-book highlights, hidden the whole time.
    pub async fn scrape_all(
        app: &AppHandle,
        profile_dir: &std::path::Path,
        book_filter: &[String],
    ) -> Result<DataFile, ScrapeError> {
        let win = Self::window(app, profile_dir)?;
        let mut books = Self::library_books(app, profile_dir).await?;
        if !book_filter.is_empty() {
            books.retain(|b| book_filter.contains(&b.asin));
            if books.is_empty() {
                return Err(ScrapeError::Drift("no books match the configured filter".into()));
            }
        }
        let _ = &win; // window kept alive for the duration of scraping
        for book in &mut books {
            tokio::time::sleep(NAV_THROTTLE).await;
            book.highlights = Self::scrape_book(&win, &book.asin).await?;
        }
        Ok(DataFile {
            fetched_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            source: DataFile::source_notebook(),
            books,
        })
    }
}

fn opt(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_builders_embed_all_frozen_selectors() {
        let lib = library_script();
        let rows = highlights_script();
        let ready = ready_script();
        let cases: Vec<(&str, &[&str])> = vec![
            (lib.as_str(), &[sel::LIBRARY_BOOK, sel::BOOK_TITLE, sel::BOOK_AUTHOR, sel::BOOK_COVER, sel::ANNOTATED_DATE]),
            (
                rows.as_str(),
                &[
                    sel::HIGHLIGHT_ROW,
                    sel::HIGHLIGHT_TEXT,
                    sel::NOTE,
                    sel::LOCATION,
                    sel::NOTE_HEADER,
                    sel::HIGHLIGHT_COLOR,
                    sel::CONTENT_LIMIT_STATE,
                    sel::NEXT_PAGE_TOKEN,
                ],
            ),
            (ready.as_str(), &[READY_PROBE]),
        ];
        for (js, selectors) in cases {
            for s in selectors {
                assert!(js.contains(&format!("{s:?}")), "selector {s} missing from compiled JS");
            }
        }
    }

    #[test]
    fn js_scripts_self_catch() {
        // eval_with_callback swallows page exceptions; scripts must return {ok:false}
        for js in [library_script(), highlights_script(), ready_script()] {
            assert!(js.contains("try {") && js.contains("ok: false"), "no self-catch: {js}");
        }
    }

    #[test]
    fn payload_json_maps_to_model() {
        // What the injected script hands back for the fixture-shaped rows:
        // Rust computes ids, keeps nulls null, dedupes by id.
        let raw = r#"{"ok":true,"url":"https://read.amazon.com/notebook","state":"s","token":"",
          "rows":[{"text":"Process is better than product.","note":"","location":"456","page":"","color":"blue","seq":0},
                  {"text":"Process is better than product.","note":"","location":"456","page":"","color":"blue","seq":1}]}"#;
        let parsed: RowsResult = serde_json::from_str(raw).unwrap();
        assert!(parsed.ok && parsed.token.is_empty());
        assert_eq!(parsed.rows.len(), 2);
        let id = highlight_id(&parsed.rows[0].text, &parsed.rows[0].location);
        assert_eq!(id, highlight_id("Process is better than product.", "456"));
        assert_eq!(opt(parsed.rows[0].page.clone()), None);
    }

    #[test]
    fn signin_urls_detected() {
        assert!(signed_out("https://www.amazon.com/ap/signin?openid.return=1"));
        assert!(!signed_out("https://read.amazon.com/notebook?asin=B0ABC12345"));
    }

    #[test]
    fn book_url_encodes_params() {
        let u = Amazon::book_url("B0ABC 12345", "", "").to_string();
        assert_eq!(u, "https://read.amazon.com/notebook?asin=B0ABC%2012345&contentLimitState=&token=");
    }
}
