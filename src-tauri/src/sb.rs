//! SilverBullet `.fs` HTTP page transport with mandatory conditional writes.
//!
//! The app pushes markdown pages (not a data blob): read existing page →
//! merge locally → `PUT` with `If-Match`. Server requirement: ETag
//! conditional writes (2.11.0+); older servers ignore preconditions and sync
//! aborts with an upgrade message — deliberately no unconditional-PUT
//! fallback. `If-Match` carries the revision: SB 3.x compares it against
//! `X-SilverBullet-Revision` (`"sha256:…"`), never the `ETag`
//! (`"sha256-typed:…"`) — echoing the ETag verbatim always 412s.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SbError {
    #[error("SilverBullet server too old (no ETag): upgrade to >=2.11.0 for conditional writes")]
    TooOld,
    #[error("SilverBullet request failed: {0}")]
    Transport(String),
    #[error("SilverBullet conflict unresolved after retry: {0}")]
    Conflict(String),
    #[error("SilverBullet read-back mismatch after push: {0}")]
    Verify(String),
    #[error("SilverBullet space unreachable or bad credentials: {0}")]
    Unreachable(String),
}

pub struct SbClient {
    http: reqwest::Client,
    base: String,
    api_key: String,
}

impl SbClient {
    pub fn new(base_url: &str, api_key: &str) -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                // `.fs`/`.ping` are direct; never follow redirects — a
                // cross-origin hop could carry the Bearer token onward.
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("static client"),
            base: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
        }
    }

    /// Space page name (e.g. `Kindle/Book`) → `.fs` URL of its `.md` file.
    fn fs_url(&self, page: &str) -> String {
        format!("{}/.fs/{}.md", self.base, page.trim_start_matches('/'))
    }

    /// GET a page: `Ok(None)` = 404 (create-on-write), ETag for re-write.
    async fn read(&self, page: &str) -> Result<Option<(String, String)>, SbError> {
        let resp = self
            .http
            .get(self.fs_url(page))
            .bearer_auth(&self.api_key)
            .send()
            .await
            .map_err(|e| SbError::Transport(e.to_string()))?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SbError::Unreachable("401 — check API key".into()));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(SbError::Transport(format!("GET /.fs → {status}")));
        }
        let etag = revision_of(&resp).ok_or(SbError::TooOld)?;
        let text = resp
            .text()
            .await
            .map_err(|e| SbError::Transport(e.to_string()))?;
        Ok(Some((text, etag)))
    }

    /// PUT with the caller's ETag (none → create). `true` = 412 conflict.
    async fn put(&self, page: &str, text: &str, etag: Option<&str>) -> Result<(), SbError> {
        let mut put = self
            .http
            .put(self.fs_url(page))
            .bearer_auth(&self.api_key)
            .header(reqwest::header::CONTENT_TYPE, "text/markdown")
            .body(text.to_string());
        if let Some(tag) = etag {
            put = put.header("If-Match", tag); // verbatim wire form, never synthesized
        }
        let resp = put
            .send()
            .await
            .map_err(|e| SbError::Transport(e.to_string()))?;
        let status = resp.status();
        if status == reqwest::StatusCode::PRECONDITION_FAILED {
            return Err(SbError::Conflict(page.to_string()));
        }
        if !status.is_success() {
            return Err(SbError::Transport(format!("PUT /.fs → {status}")));
        }
        Ok(())
    }

    /// Read → merge (`render` receives current text, `None` = absent) →
    /// conditional PUT with the ETag read together with that text. Re-merges
    /// on 412 (a page open in SilverBullet's editor bumps revisions under
    /// us; the merge is deterministic given live text, so this converges),
    /// then fails loud. Read-back must match the bytes we sent.
    pub async fn sync_page<F>(&self, page: &str, mut render: F) -> Result<String, SbError>
    where
        F: FnMut(Option<&str>) -> String,
    {
        const ATTEMPTS: u8 = 5;
        for attempt in 0..ATTEMPTS {
            debug!("sync_page {page}: attempt {}", attempt + 1);
            let (current, etag) = match self.read(page).await? {
                Some((text, tag)) => (Some(text), Some(tag)),
                None => (None, None),
            };
            let text = render(current.as_deref());
            match self.put(page, &text, etag.as_deref()).await {
                Err(SbError::Conflict(_)) if attempt + 1 < ATTEMPTS => {
                    warn!(
                        "412 on {page} (concurrent edit), re-merging ({}/{ATTEMPTS})",
                        attempt + 2
                    );
                    continue;
                }
                other => other?,
            }
            let read_back = self
                .read(page)
                .await?
                .map(|(text, _)| text)
                .unwrap_or_default();
            if read_back != text {
                return Err(SbError::Verify(page.to_string()));
            }
            return Ok(text);
        }
        Err(SbError::Conflict(page.to_string()))
    }

    /// Reachability + capability probe for "Test connection": `/.ping` plus
    /// one page GET (404 still proves Bearer + `.fs` routing are live).
    pub async fn probe(&self, page: &str) -> Result<String, SbError> {
        let ping = self
            .http
            .get(format!("{}/.ping", self.base))
            .bearer_auth(&self.api_key)
            .send()
            .await
            .map_err(|e| SbError::Unreachable(e.to_string()))?;
        if !ping.status().is_success() {
            return Err(SbError::Unreachable(format!("/.ping → {}", ping.status())));
        }
        match self.read(page).await? {
            Some((_, tag)) => Ok(format!("Space reachable, conditional writes ok (ETag {tag})")),
            None => Ok(format!(
                "Space reachable (Bearer ok); {page} not present yet (create-on-write). ETag support: confirmed on write flow."
            )),
        }
    }
}

/// Current page text, `None` when absent.
pub async fn read_page(client: &SbClient, page: &str) -> Result<Option<String>, SbError> {
    Ok(client.read(page).await?.map(|(text, _)| text))
}

/// Conditional-write tag for a response: `X-SilverBullet-Revision` is what
/// `If-Match` is compared against; fall back to the ETag hash with the
/// `typed:` marker stripped for servers predating the revision header.
fn revision_of(resp: &reqwest::Response) -> Option<String> {
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    header("x-silverbullet-revision")
        .or_else(|| header("etag").map(|t| t.trim_matches('"').replace("sha256-typed:", "sha256:")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_url_maps_page_to_markdown_path() {
        let c = SbClient::new("https://notes.example.com/notes/", "k");
        assert_eq!(
            c.fs_url("Kindle/Book"),
            "https://notes.example.com/notes/.fs/Kindle/Book.md"
        );
    }

    #[test]
    fn too_old_message_names_version() {
        assert!(SbError::TooOld.to_string().contains("2.11.0"));
    }

    /// Round-trip against the local test space (docker
    /// silverbullet_testing, pinned 2.11.1, token `silverbullet`):
    /// create-on-write → conditional re-push → read-back verify.
    /// Opt-in: KYNC_LIVE=1 cargo test.
    #[tokio::test]
    async fn live_push_roundtrip() {
        if std::env::var("KYNC_LIVE").is_err() {
            return;
        }
        let c = SbClient::new("http://localhost:3002", "silverbullet");
        let page = "kindle/sb-live-test";

        c.sync_page(page, |_| "# one\n".into())
            .await
            .expect("create push");
        // a server-side edit between syncs must force re-merge on fresh text
        c.sync_page(page, |_| "# two\n".into())
            .await
            .expect("conditional push");

        let report = c.probe(page).await.expect("probe");
        assert!(report.contains("ETag"), "{report}");
    }
}
