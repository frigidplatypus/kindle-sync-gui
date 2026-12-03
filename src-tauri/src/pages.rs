//! Markdown page rendering + local merge — the app renders, the space only
//! stores. Ported from the predecessor `library/KindleSync.md` Lua, plus two
//! fixes: `render_fm` re-emits `# <title>`, so merging must drop the previous
//! page's rendered title from the head (or every sync would grow a title);
//! and the knobs the Lua kept in space settings (`bookPath`, `bookTag`,
//! author prefix) are app preferences (`FrontmatterConfig`) instead.
//! Merge contract: existing `## <id>` block bodies win (local edits beat
//! Amazon), new ids append after the last block, ids gone from Amazon stay,
//! the existing `bookTag` and any user preamble survive.

use crate::config::FrontmatterConfig;
use crate::model::{Book, DataFile, Highlight};

/// Lua charset `[/\:,;%%?!*()[]#&=<>@'"`~{}|]` plus whitespace: separators.
/// Dots, dashes and underscores pass through.
fn is_sep(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '/' | '\\' | ':' | ',' | ';' | '%' | '?' | '!' | '*' | '(' | ')' | '[' | ']' | '#'
                | '&' | '=' | '<' | '>' | '@' | '\'' | '"' | '`' | '~' | '{' | '}' | '|'
        )
}

/// Separators → "-", runs collapse to one "-", edge dashes trimmed, capped at
/// 80 bytes (multibyte chars kept whole) — the Lua `sanitize` byte-for-byte.
fn sanitize(title: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in title.chars() {
        if is_sep(ch) {
            pending_dash = true;
        } else {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch);
        }
    }
    let mut bytes = 0;
    let mut cut = out.len();
    for (idx, ch) in out.char_indices() {
        if bytes + ch.len_utf8() > 80 {
            cut = idx;
            break;
        }
        bytes += ch.len_utf8();
    }
    out.truncate(cut);
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "untitled".to_string()
    } else {
        out
    }
}

fn yaml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `"---\nfm\n---\n…"` → `Some(fm)`; `None` when no frontmatter.
fn frontmatter(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    Some(&rest[..end])
}

fn body_after_frontmatter(text: &str) -> &str {
    match frontmatter(text) {
        Some(fm) => {
            let after = &text[8 + fm.len()..]; // past "---\n" + fm + "\n---"
            after.strip_prefix('\n').unwrap_or(after)
        }
        None => text,
    }
}

fn fm_field(fm: Option<&str>, key: &str) -> Option<String> {
    let line = fm?.lines().find(|l| l.starts_with(&format!("{key}:")))?;
    let v = line[key.len() + 1..].trim();
    Some(
        v.strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(v)
            .to_string(),
    )
}

/// Author as internal link (or plain quoted text); quoted either way so YAML
/// keeps the value literal.
fn author_field(name: &str, cfg: &FrontmatterConfig) -> String {
    let a = name.trim().replace("[[", "").replace("]]", "").replace('|', "-");
    if a.is_empty() {
        "\"\"".to_string()
    } else if cfg.author_as_link {
        format!("\"[[{}{a}]]\"", cfg.author_prefix)
    } else {
        yaml_quote(&a)
    }
}

/// The visible head under the frontmatter: title, cover, author. Shared by
/// creation and by the merge's strip-on-rewrite so both agree on exactly
/// what we render — anything else the user added survives untouched.
fn head_lines(book: &Book, cfg: &FrontmatterConfig) -> Vec<String> {
    let mut head = vec![format!("# {}", book.title)];
    if !book.cover_url.trim().is_empty() {
        head.push(format!("![cover]({})", book.cover_url.trim()));
    }
    let author = author_display(&book.author, cfg);
    if !author.is_empty() {
        head.push(format!("## {author}"));
    }
    head
}

fn render_fm(book: &Book, fetched_at: &str, book_tag: &str, cfg: &FrontmatterConfig) -> String {
    let fm = [
        "---".to_string(),
        format!("bookTag: {}", yaml_quote(book_tag)),
        format!("asin: {}", yaml_quote(&book.asin)),
        format!("title: {}", yaml_quote(&book.title)),
        format!("author: {}", author_field(&book.author, cfg)),
        format!("cover: {}", yaml_quote(&book.cover_url)),
        format!("last_annotated: {}", yaml_quote(&book.last_annotated)),
        format!("highlights: {}", book.highlights.len()),
        format!("last_synced: {}", yaml_quote(fetched_at)),
        "---".to_string(),
    ]
    .join("\n");
    format!("{fm}\n\n{}", head_lines(book, cfg).join("\n\n"))
}

/// Author for the h2: the plain name (the frontmatter keeps the [[wikilink]]
/// form for the index; the visible heading reads as prose).
fn author_display(name: &str, _cfg: &FrontmatterConfig) -> String {
    name.trim()
        .replace("[[", "")
        .replace("]]", "")
        .replace('|', "-")
        .trim()
        .to_string()
}

/// Optional `### <locator>` heading, quote with the merge id as a
/// `[id: …]` attribute (invisible-ish metadata, not readable user data),
/// optional note. The id owns the merge, everything else in a block is
/// free text.
fn render_block(h: &Highlight) -> String {
    let mut out = String::new();
    if let Some(loc) = locator(h) {
        out.push_str(&format!("### {loc}\n\n"));
    }
    out.push_str(&format!("> {} [id: {}]", h.text, h.id));
    if !h.note.is_empty() {
        out.push_str(&format!("\n\n{}", h.note));
    }
    out
}

/// h3 locator: the extracted page when Amazon supplies one distinct from
/// the location; `page == location` means no print map for that book, so
/// the location is labeled honestly instead.
fn locator(h: &Highlight) -> Option<String> {
    let num = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_start_matches('0').to_string())
            .filter(|s| !s.is_empty())
    };
    let location = num(&h.location);
    let page = num(&h.page);
    match (page, location) {
        (Some(p), l) if Some(&p) != l.as_ref() => Some(format!("Page {p}")),
        (_, Some(l)) => Some(format!("Location {l}")),
        _ => None,
    }
}

/// Block boundary → merge id: the `[id: h…]` attribute on the quote
/// paragraph, or (legacy) the `%%h…%%` comment anchor.
fn block_id(line: &str) -> Option<String> {
    if let Some(inner) = line.strip_prefix("%%h").and_then(|l| l.strip_suffix("%%")) {
        if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Some(format!("h{inner}"));
        }
        return None;
    }
    let attr = line.strip_prefix("> ")?;
    let attr = attr.trim_end();
    let attr = attr.strip_suffix("]")?;
    let attr = attr.strip_prefix("> ").unwrap_or(attr);
    let attr = attr.strip_suffix("]")?;
    None
}

/// body → (head, blocks in page order). Head is everything before the
/// first anchor line; a block runs until the next anchor.
fn split_blocks(body: &str) -> (String, Vec<(String, String)>) {
    let lines: Vec<&str> = body.lines().collect();
    let mut head: Vec<&str> = Vec::new();
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < lines.len() && anchor_id(lines[i]).is_none() {
        head.push(lines[i]);
        i += 1;
    }
    while i < lines.len() {
        let id = anchor_id(lines[i]).expect("anchor line");
        let mut block = vec![lines[i]];
        i += 1;
        while i < lines.len() && anchor_id(lines[i]).is_none() {
            block.push(lines[i]);
            i += 1;
        }
        blocks.push((id, block.join("\n").trim_end_matches('\n').to_string()));
    }
    (
        head.join("\n").trim_end_matches('\n').to_string(),
        blocks,
    )
}

/// The head we render is re-emitted by `render_fm` on every sync, so the
/// merged head must drop exactly our lines — anything else is the user's
/// and survives untouched, else every sync duplicates the head.
fn strip_rendered_head(head: &str, book: &Book, cfg: &FrontmatterConfig) -> String {
    let ours: Vec<String> = head_lines(book, cfg);
    let lines: Vec<&str> = head.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut i = 0;
    while i < lines.len() && i < ours.len() && lines[i] == ours[i].as_str() {
        i += 1;
    }
    if i == 0 {
        return head.to_string();
    }
    lines[i..].join("\n")
}

/// Page name for a book: `<folder>/<sanitized title>`; if an existing page
/// at that name belongs to a DIFFERENT asin, disambiguate with `-<asin>`.
pub fn book_page_name(book: &Book, existing: Option<&str>, cfg: &FrontmatterConfig) -> String {
    let base = format!("{}/{}", cfg.book_folder, sanitize(&book.title));
    match existing.and_then(|text| fm_field(frontmatter(text), "asin")) {
        Some(asin) if !asin.is_empty() && asin != book.asin => {
            format!("{base}-{}", book.asin)
        }
        _ => base,
    }
}

/// Full page text for `book`, merged over `current` (existing page text,
/// `None` = create). Merge contract: existing block bodies win, new ids
/// append after the last block, ids gone from Amazon stay. Re-rendering the
/// result over itself is byte-stable.
pub fn render_book_page(
    book: &Book,
    fetched_at: &str,
    current: Option<&str>,
    cfg: &FrontmatterConfig,
) -> String {
    let Some(text) = current else {
        let mut parts = vec![render_fm(book, fetched_at, &cfg.book_tag, cfg)];
        parts.extend(book.highlights.iter().map(render_block));
        return format!("{}\n", parts.join("\n\n"));
    };
    let tag = fm_field(frontmatter(text), "bookTag").unwrap_or_else(|| cfg.book_tag.clone());
    let (head, blocks) = split_blocks(body_after_frontmatter(text));
    let head = strip_rendered_head(&head, book, cfg);
    let seen: Vec<String> = blocks.iter().map(|(id, _)| id.clone()).collect();
    let mut parts = vec![render_fm(book, fetched_at, &tag, cfg)];
    if !head.is_empty() {
        parts.push(head);
    }
    parts.extend(blocks.into_iter().map(|(_, text)| text));
    for h in &book.highlights {
        if !seen.contains(&h.id) {
            parts.push(render_block(h));
        }
    }
    format!("{}\n", parts.join("\n\n"))
}

/// Dashboard page: heading, sync stamp, one link per synced book. The Lua
/// `widgets.commandButton` line is gone — the app triggers syncs, not the
/// space. An existing dashboard's lua-fence tail (`%%…%%`) is kept.
pub fn render_dashboard(
    data: &DataFile,
    current: Option<&str>,
    cfg: &FrontmatterConfig,
) -> String {
    let mut lines = vec![
        format!("# {}", cfg.dashboard_page),
        String::new(),
        format!("Last sync {} ({} books).", data.fetched_at, data.books.len()),
        String::new(),
    ];
    for book in &data.books {
        lines.push(format!("- [[{}]]", book_page_name(book, None, cfg)));
    }
    lines.push(String::new());
    let mut out = lines.join("\n");
    if let Some(current) = current {
        if let Some(pos) = current.find("\n%%") {
            out.push_str(&current[pos..]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> FrontmatterConfig {
        FrontmatterConfig::default()
    }

    fn book() -> Book {
        Book {
            asin: "B1".into(),
            title: "Dune: Book One".into(),
            author: "Frank Herbert".into(),
            cover_url: "c".into(),
            last_annotated: "2026-01-02".into(),
            highlights: vec![
                Highlight {
                    id: highlight_id("one", "1"),
                    text: "one".into(),
                    note: String::new(),
                    location: None,
                    page: None,
                    color: None,
                },
                Highlight {
                    id: highlight_id("two", "2"),
                    text: "two".into(),
                    note: "mine".into(),
                    location: None,
                    page: None,
                    color: None,
                },
            ],
        }
    }

    fn highlight_id(text: &str, position: &str) -> String {
        crate::model::highlight_id(text, position)
    }

    #[test]
    fn sanitize_mirrors_lua_rules() {
        assert_eq!(sanitize("Dune: Book One"), "Dune-Book-One");
        assert_eq!(sanitize("a//b::c"), "a-b-c");
        assert_eq!(sanitize("a.b-c_d"), "a.b-c_d", "dots/dashes pass through");
        assert_eq!(sanitize(""), "untitled");
        assert_eq!(sanitize(&"x".repeat(200)).len(), 80, "80-byte cap");
    }

    #[test]
    fn create_page_is_frontmatter_plus_blocks() {
        let page = render_book_page(&book(), "2026-01-01T00:00:00Z", None, &cfg());
        assert!(page.starts_with("---\nbookTag: \"kindle/book\"\nasin: \"B1\""));
        assert!(page.contains("author: \"[[author/Frank Herbert]]\""));
        assert!(page.contains("# Dune: Book One"));
        assert!(page.contains(&format!("%%{}%%\n\n> one", highlight_id("one", "1"))));
        assert!(page.contains(&format!("%%{}%%\n\n> two\n\nmine", highlight_id("two", "2"))));
        assert!(page.ends_with('\n'));
        assert!(!page.ends_with("\n\n"), "single trailing newline");
    }

    #[test]
    fn merge_is_idempotent_no_title_growth() {
        let created = render_book_page(&book(), "t1", None, &cfg());
        let once = render_book_page(&book(), "t2", Some(&created), &cfg());
        assert_eq!(once.matches("# Dune: Book One").count(), 1);
        assert_eq!(
            once,
            render_book_page(&book(), "t2", Some(&once), &cfg()),
            "byte-stable"
        );
    }

    #[test]
    fn merge_keeps_local_edits_and_appends_new() {
        let created = render_book_page(&book(), "2026-01-01T00:00:00Z", None, &cfg());
        let edited = created.replace("> one", "> my note about one");
        let mut b = book();
        b.highlights.push(Highlight {
            id: highlight_id("three", "3"),
            text: "three".into(),
            note: String::new(),
            location: None,
            page: None,
            color: None,
        });
        b.highlights.remove(0); // gone from Amazon: edited block stays
        let merged = render_book_page(&b, "2026-01-02T00:00:00Z", Some(&edited), &cfg());
        assert!(merged.contains("> my note about one"), "local edit wins");
        assert!(
            merged.contains(&format!("%%{}%%\n\n> three", highlight_id("three", "3"))),
            "new appends"
        );
        assert!(merged.contains("last_synced: \"2026-01-02T00:00:00Z\""));
        assert!(merged.contains("bookTag: \"kindle/book\""), "tag preserved");
        assert_eq!(
            merged,
            render_book_page(&b, "2026-01-02T00:00:00Z", Some(&merged), &cfg()),
            "re-render is byte-stable"
        );
    }

    #[test]
    fn existing_tag_and_user_head_survive() {
        let created = render_book_page(&book(), "t", None, &cfg());
        let edited = created.replace("kindle/book", "kindle/scifi") + "\nMy head note\n";
        let merged = render_book_page(&book(), "t2", Some(&edited), &cfg());
        assert!(merged.contains("bookTag: \"kindle/scifi\""), "per-page tag beats pref");
        assert!(merged.contains("My head note"), "user preamble kept");
        assert_eq!(merged.matches("# Dune: Book One").count(), 1);
    }

    #[test]
    fn locator_prefers_page_labels_echoed_location() {
        let mut h = book().highlights[0].clone();
        h.location = Some("2051".into());
        h.page = Some("051".into());
        assert_eq!(locator(&h).as_deref(), Some("Page 51"));
        h.page = Some("2051".into()); // Amazon echo: no print map for the book
        assert_eq!(locator(&h).as_deref(), Some("Location 2051"));
        h.page = None;
        h.location = None;
        assert_eq!(locator(&h), None);
        let block = render_block(&h);
        assert!(block.starts_with("%%"), "anchor leads the block");
        assert!(!block.contains("###"), "no locator heading without numbers");
    }

    #[test]
    fn heading_anchors_are_not_block_boundaries() {
        // Only `%%id%%` splits blocks; a user's own `## whatever` heading
        // is body inside the enclosing block and survives every merge.
        let created = render_book_page(&book(), "t1", None, &cfg());
        let edited = created.replace("> one", "> one\n\n## my heading");
        let merged = render_book_page(&book(), "t2", Some(&edited), &cfg());
        assert!(merged.contains("## my heading"), "user heading is body");
        let id = highlight_id("one", "1");
        assert_eq!(
            merged.matches(&id).count(),
            1,
            "heading did not fork the block"
        );
    }

    #[test]
    fn preferences_move_paths_and_rendering() {
        let mut c = FrontmatterConfig {
            book_folder: "Library".into(),
            dashboard_page: "Library".into(),
            book_tag: "lib/kindle".into(),
            author_prefix: "people/".into(),
            author_as_link: true,
        };
        let page = render_book_page(&book(), "t", None, &c);
        assert_eq!(book_page_name(&book(), None, &c), "Library/Dune-Book-One");
        assert!(page.contains("bookTag: \"lib/kindle\""));
        assert!(page.contains("author: \"[[people/Frank Herbert]]\""));
        c.author_as_link = false;
        let plain = render_book_page(&book(), "t", None, &c);
        assert!(plain.contains("author: \"Frank Herbert\""));
        assert!(!plain.contains("[["), "no wikilink when disabled");
        let dash = render_dashboard(
            &DataFile {
                fetched_at: "t".into(),
                source: DataFile::source_notebook(),
                books: vec![book()],
            },
            None,
            &c,
        );
        assert!(dash.starts_with("# Library\n"));
        assert!(dash.contains("- [[Library/Dune-Book-One]]"));
    }

    #[test]
    fn page_name_collisions_disambiguate_by_asin() {
        assert_eq!(book_page_name(&book(), None, &cfg()), "Kindle/Dune-Book-One");
        let other = Book {
            asin: "B2".into(),
            ..book()
        };
        let existing = format!("---\nasin: \"B1\"\n---\nbook body\n");
        assert_eq!(
            book_page_name(&other, Some(&existing), &cfg()),
            "Kindle/Dune-Book-One-B2"
        );
        assert_eq!(
            book_page_name(&book(), Some(&existing), &cfg()),
            "Kindle/Dune-Book-One"
        );
    }

    #[test]
    fn dashboard_lists_books_and_keeps_tail() {
        let data = DataFile {
            fetched_at: "2026-01-01T00:00:00Z".into(),
            source: DataFile::source_notebook(),
            books: vec![book()],
        };
        let page = render_dashboard(&data, Some("# Kindle\n\n%%\nrequire\n%%\n"), &cfg());
        assert!(page
            .starts_with("# Kindle\n\nLast sync 2026-01-01T00:00:00Z (1 books).\n\n- [[Kindle/Dune-Book-One]]\n"));
        assert!(page.contains("%%\nrequire\n%%\n"), "user tail preserved");
    }
}
