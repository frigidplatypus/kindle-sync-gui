//! SilverBullet `.fs` HTTP push with mandatory conditional writes.
//!
//! Server requirement (user-set): the space MUST support ETag conditional
//! writes (2.11.0+). 2.9.0 sends no ETag on GET and ignores If-Match → sync
//! aborts with an upgrade message; there is deliberately no unconditional-PUT
//! fallback. ETag values pass through verbatim (SB quotes them).

use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SbError {
    #[error("SilverBullet server too old (no ETag): upgrade to >=2.11.0 (avoid 2.12.1+ for dot-prefixed dataPath, or keep dotless path)")]
    TooOld,
    #[error("SilverBullet request failed: {0}")]
    Transport(String),
    #[error("SilverBullet conflict resolution failed after retry")]
    Conflict,
    #[error("SilverBullet read-back hash mismatch after push")]
    Verify,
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
                .build()
                .expect("static client"),
            base: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
        }
    }

    fn fs_url(&self, path: &str) -> String {
        format!("{}/.fs/{}", self.base, path.trim_start_matches('/'))
    }

    fn get(&self, url: String) -> reqwest::RequestBuilder {
        self.http.get(url).bearer_auth(&self.api_key)
    }

    /// Reachability + capability probe for "Test connection".
    /// Returns a human report; errors are the user-facing diagnosis.
    pub async fn probe(&self, data_path: &str) -> Result<String, SbError> {
        let ping = self
            .get(format!("{}/.ping", self.base))
            .send()
            .await
            .map_err(|e| SbError::Unreachable(e.to_string()))?;
        if !ping.status().is_success() {
            return Err(SbError::Unreachable(format!("/.ping → {}", ping.status())));
        }
        let resp = self
            .get(self.fs_url(data_path))
            .send()
            .await
            .map_err(|e| SbError::Transport(e.to_string()))?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SbError::Unreachable("401 — check API key".into()));
        }
        let etag = etag_of(&resp);
        match (status.as_u16(), etag) {
            (404, _) => Ok(format!(
                "Space reachable (Bearer ok); {data_path} not present yet (create-on-write path). ETag support: confirmed on write flow."
            )),
            (_, Some(tag)) => Ok(format!("Space reachable, conditional writes ok (ETag {tag})")),
            (_, None) if status.is_success() => Err(SbError::TooOld),
            (code, _) => Err(SbError::Transport(format!("GET /.fs → {code}"))),
        }
    }

    /// Push `bytes` to `data_path`. GET → If-Match → PUT; missing ETag aborts.
    /// 412 → re-GET → re-PUT once; second 412 fails. Read-back hash must match.
    pub async fn push(&self, data_path: &str, bytes: &[u8]) -> Result<(), SbError> {
        let url = self.fs_url(data_path);

        let mut etag = match self.get(url.clone()).send().await {
            Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => None,
            Ok(resp) => {
                if !resp.status().is_success() {
                    return Err(SbError::Transport(format!("GET /.fs → {}", resp.status())));
                }
                Some(etag_of(&resp).ok_or(SbError::TooOld)?)
            }
            Err(e) => return Err(SbError::Transport(e.to_string())),
        };

        // Second attempt only after a 412 (someone else wrote in between).
        for attempt in 0..2u8 {
            let mut put = self
                .http
                .put(&url)
                .bearer_auth(&self.api_key)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes.to_vec());
            if let Some(tag) = &etag {
                put = put.header("If-Match", tag); // verbatim wire form, never synthesized
            }
            let resp = put.send().await.map_err(|e| SbError::Transport(e.to_string()))?;
            let status = resp.status();
            if status == reqwest::StatusCode::PRECONDITION_FAILED {
                if attempt == 1 {
                    return Err(SbError::Conflict);
                }
                let resp = self
                    .get(url.clone())
                    .send()
                    .await
                    .map_err(|e| SbError::Transport(e.to_string()))?;
                etag = Some(etag_of(&resp).ok_or(SbError::TooOld)?);
                continue;
            }
            if !(status.is_success()) {
                return Err(SbError::Transport(format!("PUT /.fs → {status}")));
            }
            break;
        }

        self.verify(&url, bytes).await
    }

    async fn verify(&self, url: &str, bytes: &[u8]) -> Result<(), SbError> {
        let resp = self
            .get(url.to_string())
            .send()
            .await
            .map_err(|e| SbError::Transport(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(SbError::Verify);
        }
        let got: Vec<u8> = resp
            .bytes()
            .await
            .map_err(|e| SbError::Transport(e.to_string()))?
            .to_vec();
        if sha256(&got) != sha256(bytes) {
            return Err(SbError::Verify);
        }
        Ok(())
    }
}

fn sha256(bytes: &[u8]) -> String {
    crate::model::hex_lower(&Sha256::digest(bytes))
}

/// ETag header verbatim (SB sends `"<hex>"`-quoted); pass through untouched.
fn etag_of(resp: &reqwest::Response) -> Option<String> {
    resp.headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_url_normalizes() {
        let c = SbClient::new("http://localhost:3002/", "k");
        assert_eq!(c.fs_url("kindle/x.json"), "http://localhost:3002/.fs/kindle/x.json");
        assert_eq!(c.fs_url("/.hidden"), "http://localhost:3002/.fs/.hidden");
    }

    #[test]
    fn too_old_message_names_version() {
        assert!(SbError::TooOld.to_string().contains("2.11.0"));
    }

    #[test]
    fn sha256_hex_lowercase() {
        // empty-input hash is the fixed e3b0… string
        assert_eq!(&sha256(b"")[..8], "e3b0c442");
    }

    /// Round-trip against the local test space (docker
    /// silverbullet_testing, pinned 2.11.1, token `silverbullet`):
    /// create (404 path, no If-Match) → conditional re-push (If-Match path)
    /// → read-back verify. Opt-in: KYNC_LIVE=1 cargo test.
    #[tokio::test]
    async fn live_push_roundtrip() {
        if std::env::var("KYNC_LIVE").is_err() {
            return;
        }
        let c = SbClient::new("http://localhost:3002", "silverbullet");
        let path = "kindle/sb-live-test.json";

        c.push(path, br#"{"probe":1}"#).await.expect("create push");
        // a server-side edit between syncs must force re-GET → new ETag → win
        c.push(path, br#"{"probe":2}"#).await.expect("conditional push");

        let report = c.probe(path).await.expect("probe");
        assert!(report.contains("ETag"), "{report}");
    }
}
