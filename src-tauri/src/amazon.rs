//! WebKitGTK webview: login happens visible, harvesting happens same-origin.
//! The webview profile (`data_directory`) IS the session — Amazon notebook
//! demands auth ≤1 h old and re-auth is captcha/webauthn gated, so there is
//! no cookie-jar path. After the window lands on `read.amazon.com/notebook`,
//! every read is a same-origin sync XHR issued *inside* the page (the live
//! site's own endpoints): no navigation, so no ready-state races and no
//! redirect-killed JS contexts. `eval_with_callback` swallows page
//! exceptions, so every payload script self-catches.
//!
//! Selectors mirror the live-DOM extractor (predecessor `SELECTORS` + the
//! working bookmarklet's fallbacks): drift fails loud, never truncates.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use serde::Deserialize;
use tauri::{AppHandle, Manager, Url, WebviewWindowBuilder};
use tokio::sync::oneshot;

use crate::model::{highlight_id, Book, DataFile, Highlight};

pub const WINDOW_LABEL: &str = "amazon";
pub const NOTEBOOK_URL: &str = "https://read.amazon.com/notebook";

/// Progress overlay injected into the Amazon page during the fetch phase:
/// a full-window scrim with a centered card (the page underneath keeps
/// running its same-origin XHRs). `window.__ksProgress(phase, done, total)`
/// is the update hook; `total = 0` renders the indeterminate state.
const BANNER_JS: &str = r#"(function(){ try {
  if (window.__ksBanner) return;
  var s = document.createElement('style');
  s.textContent = [
    '#ks-banner { position: fixed; inset: 0; z-index: 2147483647;',
    '  display: flex; align-items: center; justify-content: center;',
    '  background: rgba(19, 25, 33, .88); font: 14px/1.5 system-ui, sans-serif;',
    '  color: #fff; }',
    '#ks-banner .card { text-align: center; max-width: 420px; width: 70%;',
    '  padding: 2rem 2.25rem; border-radius: 12px;',
    '  background: #232f3e; box-shadow: 0 12px 40px rgba(0,0,0,.5); }',
    '#ks-banner .t { font-size: 1.15rem; font-weight: 600; margin-bottom: 1.1rem;',
    '  overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }',
    '#ks-banner .b { height: 8px; border-radius: 4px; overflow: hidden;',
    '  background: rgba(255,255,255,.18); }',
    '#ks-banner .f { height: 100%; width: 0%; border-radius: 4px;',
    '  background: #f0c14b; transition: width .25s ease; }',
    '#ks-banner .c { margin-top: .8rem; font-size: .9rem; opacity: .85; }',
    '#ks-banner.ind .f { width: 30%; animation: ks-slide 1.2s ease-in-out infinite; }',
    '@keyframes ks-slide { 0% { margin-left: -30%; } 100% { margin-left: 100%; } }',
  ].join('\n');
  document.head.appendChild(s);
  var b = document.createElement('div');
  b.id = 'ks-banner';
  b.innerHTML = '<div class="card"><div class="t" id="ks-t">Starting…</div>' +
    '<div class="b"><div class="f" id="ks-f"></div></div>' +
    '<div class="c" id="ks-c"></div></div>';
  (document.body || document.documentElement).appendChild(b);
  window.__ksBanner = true;
  window.__ksProgress = function (phase, done, total) {
    var t = document.getElementById('ks-t'), f = document.getElementById('ks-f');
    var c = document.getElementById('ks-c');
    if (!t || !f || !c) return;
    t.textContent = phase;
    if (total > 0) {
      b.classList.remove('ind');
      f.style.width = Math.round(100 * done / total) + '%';
      c.textContent = done + ' / ' + total + ' books';
    } else {
      b.classList.add('ind');
      f.style.width = '';
      c.textContent = '';
    }
  };
} catch (e) {} })()"#;

/// Single place to update on Amazon DOM drift. Fallback selectors carry the
/// live page's current structure (library container + rows), not just the
/// historical `kp-notebook-*` classes.
mod sel {
    pub const LIBRARY_BOOK: &str = ".kp-notebook-library-each-book";
    pub const LIBRARY_CONTAINER: &str = "#kp-notebook-library";
    pub const LIBRARY_SCROLLER: &str = "#library-section .a-scroller, #library .a-scroller";
    pub const LIBRARY_NEXT: &str = ".kp-notebook-library-next-page-start";
    pub const BOOK_TITLE: &str = "h2.kp-notebook-searchable";
    pub const BOOK_AUTHOR: &str = "p.kp-notebook-searchable";
    pub const BOOK_COVER: &str = ".kp-notebook-cover-image";
    pub const ANNOTATED_DATE: &str = "input[id^='kp-notebook-annotated-date']";
    pub const ANNOTATIONS_HOST: &str = "#kp-notebook-annotations, .kp-notebook-annotations";
    pub const ANNOTATION_ROW: &str = ".a-row.a-spacing-base";
    pub const CONTENT_LIMIT_STATE: &str = ".kp-notebook-content-limit-state";
    pub const NEXT_PAGE_TOKEN: &str = ".kp-notebook-annotations-next-page-start";
    pub const HIGHLIGHT_TEXT: &str = "#highlight, .kp-notebook-highlight";
    pub const NOTE: &str = "#note, .kp-notebook-note";
    pub const LOCATION: &str = "input[id^='kp-annotation-location']";
    pub const NOTE_HEADER: &str = "#annotationHighlightHeader, #annotationNoteHeader";
    pub const HIGHLIGHT_COLOR: &str = ".kp-notebook-highlight";
}

const EVAL_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const NAV_THROTTLE: Duration = Duration::from_millis(500);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug)]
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
// Payload shapes (returned by self-catching page scripts as JSON)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct DiscoverResult {
    ok: bool,
    #[serde(default)]
    err: String,
    #[serde(default)]
    url: String,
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
    url: String,
    #[serde(default)]
    rows: Vec<JsRow>,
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
    #[serde(default)]
    seq: u32,
}

// ---------------------------------------------------------------------------
// Page scripts. All sync (XMLHttpRequest, no Promises — eval results must be
// plain values). All self-catch to {ok:false, err}.
// ---------------------------------------------------------------------------

/// Shared helpers injected into both harvest scripts.
const HELPERS: &str = r#"
  var txt = function(el) { return el && el.textContent ? el.textContent.replace(/\s+/g,' ').trim() : ''; };
  var val = function(el) { return el && ((el.value || el.getAttribute('value') || '')).trim ? ((el.value || el.getAttribute('value') || '').trim()) : ''; };
  var parse = function(html) { var d = document.implementation.createHTMLDocument(''); d.documentElement.innerHTML = html; return d; };
  var get = function(url) { var x = new XMLHttpRequest(); x.open('GET', url, false); x.send(); return { status: x.status, html: x.responseText }; };
"#;

/// The library page: nudge the lazy-load scroller, read cards (historical
/// class first, live-container fallback), follow library pagination with
/// same-origin XHR. Empty `books` = still hydrating, caller re-polls.
pub fn discover_script() -> String {
    static JS: LazyLock<String> = LazyLock::new(|| {
        format!(
            r#"(function(){{
  try {{
    {HELPERS}
    var cards = function(root) {{
      var els = root.querySelectorAll({LIBRARY_BOOK:?});
      if (!els.length) {{
        var lib = root.querySelector({LIBRARY_CONTAINER:?});
        els = lib ? lib.children : [];
      }}
      var out = [];
      for (var i = 0; i < els.length; i++) {{
        var el = els[i];
        if (el.tagName !== 'DIV' && !el.querySelector) continue;
        var t = el.querySelector({BOOK_TITLE:?}) || el.querySelector('h2');
        if (!t) continue;
        var a = el.querySelector({BOOK_AUTHOR:?}) || el.querySelector('p');
        var c = el.querySelector({BOOK_COVER:?}) || el.querySelector('img');
        var d = el.querySelector({ANNOTATED_DATE:?});
        out.push({{
          asin: el.getAttribute('id') || '',
          title: txt(t),
          author: (a ? txt(a) : '').replace(/^.*?:\s*/, ''),
          cover_url: (c && c.getAttribute('src')) ? c.getAttribute('src').replace(/\._S[XY]\d+_/g, '._SX1024_') : '',
          last_annotated: val(d)
        }});
      }}
      return out;
    }};
    var tokenOf = function(root) {{
      var n = root.querySelector({LIBRARY_NEXT:?});
      return n ? ((n.value || n.getAttribute('value') || '').trim()) : '';
    }};
    var scroller = document.querySelector({LIBRARY_SCROLLER:?});
    if (scroller) {{
      scroller.scrollTop = scroller.scrollHeight;
      scroller.dispatchEvent(new Event('scroll', {{ bubbles: true }}));
    }}
    var seen = {{}}, books = [];
    var push = function(list) {{
      for (var i = 0; i < list.length; i++) {{
        var b = list[i];
        var key = b.asin || b.title + '|' + b.author;
        if (!seen[key]) {{ seen[key] = 1; books.push(b); }}
      }}
    }};
    push(cards(document));
    var token = tokenOf(document), guard = 0;
    while (token && guard++ < 100) {{
      var r = get('{NOTEBOOK}?library=list&token=' + encodeURIComponent(token));
      if (r.status !== 200) return {{ ok: false, err: 'library page fetch ' + r.status, url: location.href, books: [] }};
      var page = parse(r.html);
      push(cards(page));
      var next = tokenOf(page);
      if (next === token) break;
      token = next;
    }}
    return {{ ok: true, url: location.href, books: books, err: '' }};
  }} catch (e) {{
    return {{ ok: false, err: String(e), url: location.href, books: [] }};
  }}
}})()"#,
            HELPERS = HELPERS,
            NOTEBOOK = NOTEBOOK_URL,
            LIBRARY_BOOK = sel::LIBRARY_BOOK,
            LIBRARY_CONTAINER = sel::LIBRARY_CONTAINER,
            LIBRARY_SCROLLER = sel::LIBRARY_SCROLLER,
            LIBRARY_NEXT = sel::LIBRARY_NEXT,
            BOOK_TITLE = sel::BOOK_TITLE,
            BOOK_AUTHOR = sel::BOOK_AUTHOR,
            BOOK_COVER = sel::BOOK_COVER,
            ANNOTATED_DATE = sel::ANNOTATED_DATE,
        )
    });
    JS.clone()
}

/// All highlights of one book, following pagination with same-origin XHR.
/// Pagination exhaustion is the only stop; a failed page is a loud error.
pub fn fetch_book_script(asin: &str) -> String {
    format!(
        r#"(function(){{
  try {{
    {HELPERS}
    var noteText = function(el) {{
      if (!el) return '';
      var h = el.innerHTML.replace(/<br\s*\/?>/gi, '\n').replace(/<[^>]*>/g, '');
      return h.split('\n').map(function(l) {{ return l.trim(); }}).filter(Boolean).join('\n').trim();
    }};
    var asin = {ASIN:?};
    var rows = [], token = '', cls = '', kept = 0, guard = 0;
    while (guard++ < 200) {{
      var url = '{NOTEBOOK}?asin=' + encodeURIComponent(asin) +
        '&contentLimitState=' + encodeURIComponent(cls) + '&token=' + encodeURIComponent(token);
      var r = get(url);
      if (r.status !== 200) return {{ ok: false, err: 'book fetch ' + r.status + ' for ' + asin, url: location.href, rows: [] }};
      var doc = parse(r.html);
      var host = doc.querySelector({ANNOTATIONS_HOST:?});
      var els = host ? host.children : [];
      if (!els.length) {{
        els = doc.querySelectorAll({ANNOTATION_ROW:?});
      }}
      for (var i = 0; i < els.length; i++) {{
        var row = els[i];
        if (!row.classList || !row.classList.contains('a-spacing-base')) continue;
        var text = txt(row.querySelector({HIGHLIGHT_TEXT:?}));
        var note = noteText(row.querySelector({NOTE:?}));
        if (!text && !note) continue;
        var loc = row.querySelector({LOCATION:?});
        var header = txt(row.querySelector({NOTE_HEADER:?}));
        var nums = header.match(/\d+/g) || [];
        var colorEl = row.querySelector({HIGHLIGHT_COLOR:?});
        var cm = String(colorEl ? (colorEl.className || '') : '').match(/kp-notebook-highlight-(\w+)/);
        rows.push({{ text: text, note: note, location: val(loc), page: nums.length ? nums[nums.length - 1] : '', color: cm ? cm[1] : '', seq: kept }});
        kept++;
      }}
      var tk = doc.querySelector({NEXT_PAGE_TOKEN:?});
      var st = doc.querySelector({CONTENT_LIMIT_STATE:?});
      var next = tk ? ((tk.value || tk.getAttribute('value') || '').trim()) : '';
      cls = st ? ((st.value || st.getAttribute('value') || '').trim()) : cls;
      if (!next || next === token) break;
      token = next;
    }}
    return {{ ok: true, url: location.href, rows: rows, err: '' }};
  }} catch (e) {{
    return {{ ok: false, err: String(e), url: location.href, rows: [] }};
  }}
}})()"#,
        HELPERS = HELPERS,
        NOTEBOOK = NOTEBOOK_URL,
        ASIN = asin,
        ANNOTATIONS_HOST = sel::ANNOTATIONS_HOST,
        ANNOTATION_ROW = sel::ANNOTATION_ROW,
        NEXT_PAGE_TOKEN = sel::NEXT_PAGE_TOKEN,
        CONTENT_LIMIT_STATE = sel::CONTENT_LIMIT_STATE,
        HIGHLIGHT_TEXT = sel::HIGHLIGHT_TEXT,
        NOTE = sel::NOTE,
        LOCATION = sel::LOCATION,
        NOTE_HEADER = sel::NOTE_HEADER,
        HIGHLIGHT_COLOR = sel::HIGHLIGHT_COLOR,
    )
}

/// Page census for drift errors: URL, title, and the notebook class names
/// actually present, so drift is identifiable from the log alone.
fn page_report_script() -> String {
    r#"(function(){ try {
  var census={};
  var els=document.querySelectorAll('[class*=kp-notebook],[class*=annotation]');
  for(var i=0;i<els.length&&i<400;i++){
    var cs=els[i].className;
    if(typeof cs!=='string')continue;
    cs.split(/\s+/).forEach(function(c){
      if(c.indexOf('kp-notebook')===0||c.indexOf('annotation')>=0)
        census[c]=(census[c]||0)+1;});
  }
  var lib=document.querySelectorAll('#kp-notebook-library > div').length;
  return {ok:true,url:location.href.slice(0,160),title:(document.title||'').slice(0,80),
          ready:document.readyState,libraryCards:lib,census:census};
}catch(e){return {ok: false,url:location.href.slice(0,160),err:String(e)}}})()"#
        .to_string()
}

fn signed_out(url: &str) -> bool {
    url.contains("/ap/signin") || url.contains("/ap/cvf") || url.contains("/ap/mwa")
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

pub struct Amazon;

impl Amazon {
    /// Create (or fetch) the amazon webview with the persistent profile.
    pub fn window(
        app: &AppHandle,
        profile_dir: &std::path::Path,
    ) -> Result<tauri::WebviewWindow, ScrapeError> {
        if let Some(w) = app.get_webview_window(WINDOW_LABEL) {
            return Ok(w);
        }
        std::fs::create_dir_all(profile_dir).map_err(|e| ScrapeError::Driver(e.to_string()))?;
        let start: Url = NOTEBOOK_URL.parse().expect("static url");
        WebviewWindowBuilder::new(app, WINDOW_LABEL, tauri::WebviewUrl::External(start))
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
        serde_json::from_str(&raw)
            .map_err(|e| ScrapeError::Driver(format!("bad eval payload {e}: {raw}")))
    }

    /// Load the notebook document (blank hop: reused windows skip same-URL
    /// reloads), then harvest by same-origin XHR. The window must stay
    /// visible — WebKitGTK defers JS in hidden windows — so it stays mapped
    /// but click-through during the fetch phase, with a progress banner
    /// injected into the page.
    pub async fn sign_in(
        app: &AppHandle,
        profile_dir: &std::path::Path,
    ) -> Result<DataFile, ScrapeError> {
        let win = Self::window(app, profile_dir)?;
        win.show().map_err(|e| ScrapeError::Driver(e.to_string()))?;
        win.set_focus()
            .map_err(|e| ScrapeError::Driver(e.to_string()))?;
        Self::load_notebook(&win).await?;
        // Discovery may need the user to sign in — keep the window reachable.
        let books = Self::discover(&win).await?;
        Self::lock_click_through(&win);
        Self::install_banner(&win);
        let result = Self::fetch_all(&win, books).await;
        Self::unlock_click_through(&win);
        Self::hide_window(&win).await;
        result
    }

    /// Explicit re-download: same as sign_in but the session must already be
    /// alive (login-wait deadline collapses to one page load).
    pub async fn scrape_all(
        app: &AppHandle,
        profile_dir: &std::path::Path,
    ) -> Result<DataFile, ScrapeError> {
        let win = Self::window(app, profile_dir)?;
        win.show().map_err(|e| ScrapeError::Driver(e.to_string()))?;
        Self::load_notebook(&win).await?;
        let books = Self::discover(&win).await?;
        Self::lock_click_through(&win);
        Self::install_banner(&win);
        let result = Self::fetch_all(&win, books).await;
        Self::unlock_click_through(&win);
        Self::hide_window(&win).await;
        result
    }

    /// Click-through: window stays mapped (JS keeps running) but ignores all
    /// cursor events — the user cannot click, focus, or type into it.
    fn lock_click_through(win: &tauri::WebviewWindow) {
        Self::set_click_through(win, true);
    }

    /// Restore the scrape window's interactivity (the next sign-in must be
    /// able to type credentials into it).
    fn unlock_click_through(win: &tauri::WebviewWindow) {
        Self::set_click_through(win, false);
    }

    fn set_click_through(win: &tauri::WebviewWindow, ignore: bool) {
        if let Err(e) = win.set_ignore_cursor_events(ignore) {
            warn!("set_ignore_cursor_events({ignore}): {e}");
        }
    }

    /// Inject the progress banner into the Amazon page (best-effort — a page
    /// that can't be decorated must never fail a scrape).
    fn install_banner(win: &tauri::WebviewWindow) {
        if let Err(e) = win.eval(BANNER_JS) {
            warn!("install banner: {e}");
        }
    }

    /// Push a progress tick into the page's banner (best-effort).
    fn banner_progress(win: &tauri::WebviewWindow, phase: &str, done: usize, total: usize) {
        let js = format!(
            "window.__ksProgress && window.__ksProgress({}, {}, {});",
            serde_json::to_string(phase).expect("static"),
            done,
            total
        );
        if let Err(e) = win.eval(js) {
            warn!("banner progress: {e}");
        }
    }

    /// Fetch every book's highlights, reporting progress in the page banner.
    async fn fetch_all(
        win: &tauri::WebviewWindow,
        books: Vec<JsBook>,
    ) -> Result<DataFile, ScrapeError> {
        let mut books: Vec<Book> = books
            .into_iter()
            .map(|b| Book {
                asin: b.asin,
                title: b.title,
                author: b.author,
                cover_url: b.cover_url,
                last_annotated: b.last_annotated,
                highlights: vec![],
            })
            .collect();
        let total = books.len();
        for (i, book) in books.iter_mut().enumerate() {
            Self::banner_progress(win, &format!("Downloading {}", book.title), i, total);
            tokio::time::sleep(NAV_THROTTLE).await;
            book.highlights = Self::fetch_book(win, &book.asin).await?;
        }
        Self::banner_progress(win, "Finishing up…", total, total);
        let data = DataFile {
            fetched_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            source: DataFile::source_notebook(),
            books,
        };
        info!(
            "harvest: {} books, {} highlights",
            data.books.len(),
            data.books.iter().map(|b| b.highlights.len()).sum::<usize>()
        );
        Ok(data)
    }

    /// Hide the scrape window and verify it actually went away. A single
    /// `hide()` can be swallowed by the compositor (the window re-appears
    /// on top); retry until `is_visible` reports false, then log loud.
    async fn hide_window(win: &tauri::WebviewWindow) {
        for attempt in 1..=3u8 {
            if let Err(e) = win.hide() {
                warn!("hide amazon window: {e}");
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            if !win.is_visible().unwrap_or(true) {
                return;
            }
            warn!("amazon window still visible after hide (attempt {attempt}/3)");
        }
        if win.is_visible().unwrap_or(true) {
            error!("amazon window would not hide — close it manually");
        }
    }

    /// Get the window onto a fresh notebook document. The blank hop forces
    /// real document replacement (WebKit skips same-URL reloads).
    async fn load_notebook(win: &tauri::WebviewWindow) -> Result<(), ScrapeError> {
        let blank: Url = "about:blank".parse().expect("static url");
        win.navigate(blank)
            .map_err(|e| ScrapeError::Driver(e.to_string()))?;
        tokio::time::sleep(POLL_INTERVAL).await;
        let start: Url = NOTEBOOK_URL.parse().expect("static url");
        win.navigate(start)
            .map_err(|e| ScrapeError::Driver(e.to_string()))?;
        Ok(())
    }

    /// Poll discovery until the library has cards. An expired session
    /// surfaces as a signin URL; a loaded-but-cardless page past the
    /// deadline is drift, reported with a page census.
    async fn discover(win: &tauri::WebviewWindow) -> Result<Vec<JsBook>, ScrapeError> {
        let started = std::time::Instant::now();
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            // Page still loading kills the eval; the deadline bounds the wait.
            let r = match Self::eval_json::<DiscoverResult>(win, &discover_script()).await {
                Ok(r) => r,
                Err(ScrapeError::Driver(_)) => {
                    if started.elapsed() > LOGIN_TIMEOUT {
                        return Err(ScrapeError::Auth); // human never finished
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            if signed_out(&r.url) {
                return Err(ScrapeError::Auth);
            }
            if !r.ok {
                return Err(ScrapeError::Drift(format!(
                    "library extract error: {} | {}",
                    r.err,
                    Self::report(win).await
                )));
            }
            if !r.books.is_empty() {
                debug!("library: {} books", r.books.len());
                return Ok(r.books);
            }
            if started.elapsed() > LOGIN_TIMEOUT {
                return Err(ScrapeError::Drift(format!(
                    "library never hydrated: {}",
                    Self::report(win).await
                )));
            }
        }
    }

    /// One book's highlights, deduped by the frozen `highlight_id` anchors.
    async fn fetch_book(
        win: &tauri::WebviewWindow,
        asin: &str,
    ) -> Result<Vec<Highlight>, ScrapeError> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<Highlight> = Vec::new();
        let page: RowsResult = Self::eval_json(win, &fetch_book_script(asin)).await?;
        if signed_out(&page.url) {
            return Err(ScrapeError::Auth);
        }
        if !page.ok {
            return Err(ScrapeError::Drift(format!(
                "row extract error: {} | {}",
                page.err,
                Self::report(win).await
            )));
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
        debug!("fetch {asin}: {} highlights", out.len());
        Ok(out)
    }

    async fn report(win: &tauri::WebviewWindow) -> String {
        match Self::eval_json::<serde_json::Value>(win, &page_report_script()).await {
            Ok(v) => v.to_string(),
            Err(e) => format!("(report eval failed: {e})"),
        }
    }
}

fn opt(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_scripts_embed_frozen_selectors() {
        let lib = discover_script();
        let rows = fetch_book_script("B0TEST");
        let cases: Vec<(&str, &[&str])> = vec![
            (
                lib.as_str(),
                &[
                    sel::LIBRARY_BOOK,
                    sel::LIBRARY_CONTAINER,
                    sel::LIBRARY_SCROLLER,
                    sel::LIBRARY_NEXT,
                    sel::BOOK_TITLE,
                    sel::BOOK_AUTHOR,
                    sel::BOOK_COVER,
                    sel::ANNOTATED_DATE,
                ],
            ),
            (
                rows.as_str(),
                &[
                    sel::ANNOTATIONS_HOST,
                    sel::ANNOTATION_ROW,
                    sel::CONTENT_LIMIT_STATE,
                    sel::NEXT_PAGE_TOKEN,
                    sel::HIGHLIGHT_TEXT,
                    sel::NOTE,
                    sel::LOCATION,
                    sel::NOTE_HEADER,
                    sel::HIGHLIGHT_COLOR,
                ],
            ),
        ];
        for (js, selectors) in cases {
            for s in selectors {
                assert!(
                    js.contains(&format!("{s:?}")),
                    "selector {s} missing from compiled JS"
                );
            }
        }
        assert!(
            lib.contains(NOTEBOOK_URL) && rows.contains(NOTEBOOK_URL),
            "scripts must fetch the live endpoint"
        );
        assert!(
            rows.contains("B0TEST"),
            "asin must compile into the fetch script"
        );
    }

    #[test]
    fn page_scripts_self_catch() {
        // eval_with_callback swallows page exceptions; scripts must return {ok:false}
        for js in [
            discover_script(),
            fetch_book_script("X"),
            page_report_script(),
        ] {
            assert!(
                js.contains("try {") && js.contains("ok: false"),
                "no self-catch: {js}"
            );
        }
    }

    #[test]
    fn payload_json_maps_to_model() {
        // What the fetch script hands back for fixture-shaped rows:
        // Rust computes ids, keeps nulls null, dedupes by id.
        let raw = r#"{"ok":true,"url":"https://read.amazon.com/notebook?asin=B1",
          "rows":[{"text":"Process is better than product.","note":"","location":"456","page":"","color":"blue","seq":0},
                  {"text":"Process is better than product.","note":"","location":"456","page":"","color":"blue","seq":1}]}"#;
        let parsed: RowsResult = serde_json::from_str(raw).unwrap();
        assert!(parsed.ok && parsed.err.is_empty());
        assert_eq!(parsed.rows.len(), 2);
        let id = highlight_id(&parsed.rows[0].text, &parsed.rows[0].location);
        assert_eq!(id, highlight_id("Process is better than product.", "456"));
        assert_eq!(opt(parsed.rows[0].page.clone()), None);
    }

    #[test]
    fn signin_urls_detected() {
        assert!(signed_out(
            "https://www.amazon.com/ap/signin?openid.return=1"
        ));
        assert!(!signed_out(
            "https://read.amazon.com/notebook?asin=B0ABC12345"
        ));
    }
}
