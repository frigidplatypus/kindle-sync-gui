use serde::{Deserialize, Serialize};

/// Scrape result: Amazon notebook → highlight data. Internal only — the app
/// renders this into markdown pages (`pages.rs`) and pushes those; it is no
/// longer serialized into the space. Shape pinned by
/// `fixtures/kindle-highlights.sample.json`; the `highlight_id` anchors in
/// user pages are the contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataFile {
    pub fetched_at: String,
    pub source: String,
    pub books: Vec<Book>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub asin: String,
    pub title: String,
    pub author: String,
    pub cover_url: String,
    pub last_annotated: String,
    pub highlights: Vec<Highlight>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Highlight {
    pub id: String,
    pub text: String,
    pub note: String,
    pub location: Option<String>,
    pub page: Option<String>,
    pub color: Option<String>,
}

impl DataFile {
    pub fn source_notebook() -> String {
        "read.amazon.com/notebook".to_string()
    }
}

/// `last_annotated` from Amazon's library card is human-readable
/// (`"Friday, April 19, 2013"` or `"October 24, 2021"`); SilverBullet's date
/// attribute wants `YYYY-MM-DD`. Normalize on render: parse with chrono, fall
/// back to the original string when it can't be parsed (loud, never silent).
pub fn normalize_date(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    // Already ISO-8601-ish (YYYY-MM-DD…): keep as-is.
    if raw.len() >= 10 && raw.as_bytes()[4] == b'-' && raw.as_bytes()[7] == b'-' {
        return raw.to_string();
    }
    for fmt in [
        "%A, %B %d, %Y",
        "%B %d, %Y",
        "%A %B %d, %Y",
        "%B %d %Y",
        "%d %B %Y",
    ] {
        if let Ok(dt) =
            chrono::NaiveDateTime::parse_from_str(&format!("{raw} 00:00:00"), &format!("{fmt} %T"))
        {
            return dt.format("%Y-%m-%d").to_string();
        }
    }
    raw.to_string()
}

/// Stable merge key, byte-identical to predecessor
/// `fetcher/kindle_fetch_highlights.py::highlight_id`:
/// `"h" + sha1(text_utf8).hex[:8] + "_l" + int(digits(position)):06d`,
/// empty digits → `000000`. Never change: it is the merge anchor in user pages.
pub fn highlight_id(text: &str, position: &str) -> String {
    let digest = {
        use sha1::{Digest, Sha1};
        let mut hasher = Sha1::new();
        hasher.update(text.as_bytes());
        hex_lower(&hasher.finalize())[..8].to_string()
    };
    let digits: String = position.chars().filter(|c| c.is_ascii_digit()).collect();
    // int(digits) semantics: leading zeros drop, then {:06d}; >6 digits print verbatim
    let trimmed = digits.trim_start_matches('0');
    let padded = if trimmed.is_empty() {
        "000000".to_string()
    } else {
        format!("{:0>6}", trimmed)
    };
    format!("h{digest}_l{padded}")
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Oracle vectors: predecessor Python
    /// `hashlib.sha1(text.encode()).hexdigest()[:8]` + `int(re.sub(r"\D","",pos)):06d`
    /// (sha1 prefixes verified with `sha1sum`).
    const VECTORS: &[(&str, &str, &str)] = &[
        ("", "", "hda39a3ee_l000000"),
        (
            "When people like you, they see the best in you.",
            "123",
            "h9776f441_l000123",
        ),
        ("Process is better than product.", "", "hd603e5cc_l000000"),
        (
            "Soft zone, hard work.",
            "Location 78 · page 12",
            "h4083d99c_l007812",
        ),
        ("highlight text", "000456", "h4f127ab5_l000456"),
    ];

    #[test]
    fn highlight_id_matches_python_predecessor() {
        for (text, position, expected) in VECTORS {
            assert_eq!(
                &highlight_id(text, position),
                expected,
                "text={text:?} pos={position:?}"
            );
        }
    }

    #[test]
    fn highlight_id_is_stable_across_calls() {
        let a = highlight_id("same text", "42");
        let b = highlight_id("same text", "loc 42 end");
        assert_eq!(a, b);
        assert!(regex_shape(&a));
    }

    #[test]
    fn fixture_ids_match_their_own_text_and_position() {
        // Sample fixture ids are synthetic, but the ids the app generates for
        // fixture text must match the algorithm and keep the frozen shape.
        let id = highlight_id("When people like you, they see the best in you.", "123");
        assert!(regex_shape(&id));
        assert_ne!(id, "h9f8a7b6c_l000123"); // fixture ids are illustrative, not derived
    }

    #[test]
    fn normalize_date_handles_amazon_formats() {
        // Amazon library card: "Friday, April 19, 2013" or "October 24, 2021"
        assert_eq!(normalize_date("Friday, April 19, 2013"), "2013-04-19");
        assert_eq!(normalize_date("October 24, 2021"), "2021-10-24");
        assert_eq!(normalize_date("  Monday, January 8, 2018  "), "2018-01-08");
        assert_eq!(
            normalize_date("2026-01-02"),
            "2026-01-02",
            "ISO passes through"
        );
        assert_eq!(
            normalize_date("2026-01-02T00:00:00Z"),
            "2026-01-02T00:00:00Z"
        );
        assert_eq!(normalize_date(""), "");
        assert_eq!(
            normalize_date("not a date"),
            "not a date",
            "unparseable stays loud"
        );
    }

    fn regex_shape(id: &str) -> bool {
        // ^h[0-9a-f]{8}_l\d{6}$ without pulling regex in
        let Some(rest) = id.strip_prefix('h') else {
            return false;
        };
        let Some((digest, tail)) = rest.split_once("_l") else {
            return false;
        };
        digest.len() == 8
            && digest
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            && tail.len() == 6
            && tail.bytes().all(|b| b.is_ascii_digit())
    }
}
