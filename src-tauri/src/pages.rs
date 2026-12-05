//! Markdown page rendering + local merge — the app renders, the space only
//! stores. Ported from the predecessor `library/KindleSync.md` Lua, plus two
//! fixes: `render_fm` re-emits `# <title>`, so merging must drop the previous
//! page's rendered title from the head (or every sync would grow a title);
//! and the knobs the Lua kept in space settings (`bookPath`, author
//! prefix) are app preferences (`FrontmatterConfig`) instead.
//! Merge contract: existing `## <id>` block bodies win (local edits beat
//! Amazon), new ids append after the last block, ids gone from Amazon stay,
//! and any user preamble survives.

use crate::config::FrontmatterConfig;
use crate::model::{normalize_date, Book, DataFile, Highlight};

/// Lua charset `[/\:,;%%?!*()[]#&=<>@'"`~{}|]` plus whitespace: separators.
/// Dots, dashes and underscores pass through.
fn is_sep(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '/' | '\\'
                | ':'
                | ','
                | ';'
                | '%'
                | '?'
                | '!'
                | '*'
                | '('
                | ')'
                | '['
                | ']'
                | '#'
                | '&'
                | '='
                | '<'
                | '>'
                | '@'
                | '\''
                | '"'
                | '`'
                | '~'
                | '{'
                | '}'
                | '|'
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
pub fn frontmatter(text: &str) -> Option<&str> {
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

pub fn fm_field(fm: Option<&str>, key: &str) -> Option<String> {
    let line = fm?.lines().find(|l| l.starts_with(&format!("{key}:")))?;
    let v = line[key.len() + 1..].trim();
    Some(
        v.strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(v)
            .to_string(),
    )
}

/// Split a multi-author string ("A and B", "A, B, and C") into individual
/// names; separators and stray punctuation are trimmed.
fn author_names(name: &str) -> Vec<String> {
    let cleaned = name
        .trim()
        .replace("[[", "")
        .replace("]]", "")
        .replace('|', "-");
    let mut out = Vec::new();
    for part in cleaned.split(" and ") {
        for piece in part.split(',') {
            let t = piece.trim().trim_start_matches(['&']).trim().to_string();
            if !t.is_empty() {
                out.push(t);
            }
        }
    }
    out
}

/// Author as internal links (one [[author/<name>]] per author) or plain
/// quoted text; quoted either way so YAML keeps the value literal.
fn author_field(name: &str, cfg: &FrontmatterConfig) -> String {
    let names = author_names(name);
    if names.is_empty() {
        "\"\"".to_string()
    } else if cfg.author_as_link {
        let links: Vec<String> = names
            .iter()
            .map(|n| format!("[[{}{n}]]", cfg.author_prefix))
            .collect();
        yaml_quote(&links.join(", "))
    } else {
        yaml_quote(&names.join(", "))
    }
}

/// `tags:` value in SilverBullet's recommended style: bare space-separated
/// words, unquoted (Reference/Concepts/Frontmatter). Book tags are single
/// slash paths (`kindle/book`) — no spaces, so one word; extra user tags can
/// be appended space-separated.
fn tags_field(book_tag: &str) -> String {
    book_tag.trim().to_string()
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

fn render_fm(book: &Book, fetched_at: &str, cfg: &FrontmatterConfig) -> String {
    let fm = [
        "---".to_string(),
        format!("tags: {}", tags_field(&cfg.book_tag)),
        format!("asin: {}", yaml_quote(&book.asin)),
        format!("title: {}", yaml_quote(&book.title)),
        format!("author: {}", author_field(&book.author, cfg)),
        format!("cover: {}", yaml_quote(&book.cover_url)),
        format!(
            "last_annotated: {}",
            yaml_quote(&normalize_date(&book.last_annotated))
        ),
        format!("highlights: {}", book.highlights.len()),
        format!("last_synced: {}", yaml_quote(fetched_at)),
        "---".to_string(),
    ]
    .join("\n");
    format!("{fm}\n\n{}", head_lines(book, cfg).join("\n\n"))
}

/// Author for the h2: the plain names (the frontmatter keeps the [[wikilink]]
/// form for the index; the visible heading reads as prose).
fn author_display(name: &str, _cfg: &FrontmatterConfig) -> String {
    author_names(name).join(", ")
}

/// Optional `### <locator>` heading, quote with the merge id as a
/// `[id: …]` attribute (invisible-ish metadata, not readable user data),
/// optional note, optional standalone `#<prefix><color>` tag paragraph
/// (the hashtag is indexed as a tag record → highlights queryable by color).
/// The id owns the merge; everything else in a block is free text.
fn render_block(h: &Highlight, cfg: &FrontmatterConfig) -> String {
    let mut out = String::new();
    if let Some(loc) = locator(h) {
        out.push_str(&format!("### {loc}\n\n"));
    }
    out.push_str(&format!("> {} [id: {}]", h.text, h.id));
    if !h.note.is_empty() {
        out.push_str(&format!("\n\n{}", h.note));
    }
    if let Some(tag) = color_tag(h, cfg) {
        out.push_str(&format!("\n\n{tag}"));
    }
    out
}

/// Standalone hashtag paragraph for the highlight's Amazon color, e.g.
/// `#kindle/yellow` — indexed as a tag record (tag-only paragraphs are not
/// indexed as paragraphs). Empty prefix or missing color → nothing rendered.
fn color_tag(h: &Highlight, cfg: &FrontmatterConfig) -> Option<String> {
    let prefix = cfg.highlight_tag_prefix.trim();
    let color = h.color.as_deref()?.trim();
    if prefix.is_empty() || color.is_empty() {
        return None;
    }
    Some(format!("#{}{color}", prefix))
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
fn anchor_id(line: &str) -> Option<String> {
    if let Some(inner) = line.strip_prefix("%%h").and_then(|l| l.strip_suffix("%%")) {
        if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Some(format!("h{inner}"));
        }
        return None;
    }
    let rest = line.strip_prefix("> ")?;
    let rest = rest.trim_end();
    let rest = rest.strip_suffix("]")?;
    let rest = rest.trim_end();
    let idx = rest.rfind("[id:")?;
    let rest = rest[idx + 4..].trim();
    if rest.is_empty()
        || !rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(rest.to_string())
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
    (head.join("\n").trim_end_matches('\n').to_string(), blocks)
}

/// Merge ids present in a page (in page order): every `[id: h…]` attribute
/// line or legacy `%%h…%%` anchor. Read-side of `split_blocks` for the
/// up-to-date check — the cache and the space are compared by id sets.
pub fn page_ids(text: &str) -> Vec<String> {
    body_after_frontmatter(text)
        .lines()
        .filter_map(anchor_id)
        .collect()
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
        let mut parts = vec![render_fm(book, fetched_at, cfg)];
        parts.extend(book.highlights.iter().map(|h| render_block(h, cfg)));
        return format!("{}\n", parts.join("\n\n"));
    };
    let (head, blocks) = split_blocks(body_after_frontmatter(text));
    let head = strip_rendered_head(&head, book, cfg);
    let seen: Vec<String> = blocks.iter().map(|(id, _)| id.clone()).collect();
    let mut parts = vec![render_fm(book, fetched_at, cfg)];
    if !head.is_empty() {
        parts.push(head);
    }
    parts.extend(blocks.into_iter().map(|(_, text)| text));
    for h in &book.highlights {
        if !seen.contains(&h.id) {
            parts.push(render_block(h, cfg));
        }
    }
    format!("{}\n", parts.join("\n\n"))
}

/// Dashboard page: heading, sync totals, then three baked live queries —
/// the library table (title/author/annotated/highlights), the highlight-color
/// breakdown (per-color paragraph counts), and the author rollup — each with
/// a static fallback table for renderers that don't run queries (Baked
/// Sections pattern). An existing dashboard's lua-fence tail (`%%…%%`) is
/// kept.
pub fn render_dashboard(data: &DataFile, current: Option<&str>, cfg: &FrontmatterConfig) -> String {
    let tag = tags_field(&cfg.book_tag);
    let hl_prefix = cfg.highlight_tag_prefix.trim();
    let total_hl: usize = data.books.iter().map(|b| b.highlights.len()).sum();

    let mut lines = vec![
        format!("# {}", cfg.dashboard_page),
        String::new(),
        format!(
            "Last sync {} — {} books, {} highlights.",
            data.fetched_at,
            data.books.len(),
            total_hl
        ),
        String::new(),
        "## Library".to_string(),
        String::new(),
    ];

    // Live library table: one row per book page, most-recently-annotated
    // first. `last_annotated` is an indexed date; `highlights` the count.
    lines.push(format!(
        "<!--#lua\nquery[[\n  from p = index.pages(\"{tag}\")\n  order by p.last_annotated desc nulls last\n  select {{\n    title = p.title,\n    author = p.author,\n    annotated = p.last_annotated,\n    highlights = p.highlights\n  }}\n]]\n-->"
    ));
    lines.push(String::new());
    lines.push("| Book | Author | Last annotated | Highlights |".to_string());
    lines.push("| ---- | ------ | -------------- | ---------- |".to_string());
    for book in &data.books {
        lines.push(format!(
            "| [[{}]] | {} | {} | {} |",
            book_page_name(book, None, cfg),
            author_display(&book.author, cfg),
            normalize_date(&book.last_annotated),
            book.highlights.len()
        ));
    }
    lines.push(String::new());
    lines.push("<!--/lua-->".to_string());
    lines.push(String::new());

    // Color breakdown: tag records under the prefix, one per page occurrence
    // (`index.tags()` = `{name, page, parent}` records; tag-only paragraphs
    // are NOT indexed as paragraphs — the hashtag is the index surface).
    if !hl_prefix.is_empty() {
        lines.push("## Highlights by color".to_string());
        lines.push(String::new());
        lines.push(format!(
            "<!--#lua\nquery[[\n  from t = index.tags()\n  where t.name:startsWith(\"{hl_prefix}\")\n  group by t.name\n  select {{\n    color = key,\n    occurrences = #group\n  }}\n  order by #group desc\n]]\n-->"
        ));
        lines.push(String::new());
        lines.push("| Color | Pages |".to_string());
        lines.push("| ----- | ----- |".to_string());
        let mut colors: Vec<(&str, usize)> = Vec::new();
        for book in &data.books {
            let mut seen = std::collections::HashSet::new();
            for h in &book.highlights {
                if let Some(c) = h.color.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                    seen.insert(c);
                }
            }
            for c in seen {
                match colors.iter_mut().find(|(name, _)| *name == c) {
                    Some((_, n)) => *n += 1,
                    None => colors.push((c, 1)),
                }
            }
        }
        colors.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (color, count) in &colors {
            lines.push(format!("| {color} | {count} |"));
        }
        lines.push(String::new());
        lines.push("<!--/lua-->".to_string());
        lines.push(String::new());
    }

    // Author rollup: pages per author, most-annotated authors first.
    lines.push("## Authors".to_string());
    lines.push(String::new());
    // `author` frontmatter already carries the [[wikilink]] form when
    // authorAsLink is on (the baked-section renderer parses it into a link);
    // selecting the raw key keeps both modes correct.
    lines.push(format!(
        "<!--#lua\nquery[[\n  from p = index.pages(\"{tag}\")\n  group by p.author\n  select {{\n    author = key,\n    books = #group\n  }}\n  order by #group desc\n]]\n-->",
        tag = tag
    ));
    lines.push(String::new());
    lines.push("| Author | Books |".to_string());
    lines.push("| ------ | ----- |".to_string());
    let mut authors: Vec<(String, usize)> = Vec::new();
    for book in &data.books {
        for name in author_names(&book.author) {
            match authors.iter_mut().find(|(n, _)| *n == name) {
                Some((_, n)) => *n += 1,
                None => authors.push((name, 1)),
            }
        }
    }
    authors.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (name, count) in &authors {
        lines.push(format!(
            "| [[{prefix}{name}]] | {count} |",
            prefix = cfg.author_prefix
        ));
    }
    lines.push(String::new());
    lines.push("<!--/lua-->".to_string());
    lines.push(String::new());

    lines.push("## All books".to_string());
    lines.push(String::new());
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
                    color: Some("yellow".into()),
                },
                Highlight {
                    id: highlight_id("two", "2"),
                    text: "two".into(),
                    note: "mine".into(),
                    location: None,
                    page: None,
                    color: Some("blue".into()),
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
        assert!(page.starts_with("---\ntags: kindle/book\nasin: \"B1\""));
        assert!(page.contains("author: \"[[author/Frank Herbert]]\""));
        assert!(
            page.contains("last_annotated: \"2026-01-02\""),
            "ISO date stays"
        );
        assert!(page.contains("# Dune: Book One"));
        assert!(page.contains(&format!("> one [id: {}]", highlight_id("one", "1"))));
        assert!(page.contains(&format!("> two [id: {}]\n\nmine", highlight_id("two", "2"))));
        // Amazon color → standalone hashtag paragraph (queryable per Tag docs).
        assert!(page.contains("#kindle/yellow"), "color tag rendered");
        assert!(page.contains("#kindle/blue"));
        assert!(page.ends_with('\n'));
        assert!(!page.ends_with("\n\n"), "single trailing newline");
    }

    #[test]
    fn color_tag_omitted_when_prefix_empty_or_color_missing() {
        let mut c = cfg();
        c.highlight_tag_prefix = String::new();
        let page = render_book_page(&book(), "t", None, &c);
        assert!(!page.contains("#kindle/"), "empty prefix renders no tag");
        let mut b = book();
        b.highlights[0].color = None;
        let page = render_book_page(&b, "t", None, &cfg());
        assert!(
            page.contains("#kindle/blue"),
            "other highlight still tagged"
        );
        assert!(
            !page.contains("#kindle/yellow"),
            "missing color renders nothing"
        );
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
            merged.contains(&format!("> three [id: {}]", highlight_id("three", "3"))),
            "new appends"
        );
        assert!(merged.contains("last_synced: \"2026-01-02T00:00:00Z\""));
        assert_eq!(
            merged,
            render_book_page(&b, "2026-01-02T00:00:00Z", Some(&merged), &cfg()),
            "re-render is byte-stable"
        );
    }

    #[test]
    fn user_head_survives() {
        let created = render_book_page(&book(), "t", None, &cfg());
        let edited = created + "\nMy head note\n";
        let merged = render_book_page(&book(), "t2", Some(&edited), &cfg());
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
        let block = render_block(&h, &cfg());
        assert!(block.starts_with("> "), "anchor leads the block");
        assert!(!block.contains("###"), "no locator heading without numbers");
    }

    #[test]
    fn heading_anchors_are_not_block_boundaries() {
        // Only the `[id: …]` attribute splits blocks; a user's own `## whatever` heading
        // is body inside the enclosing block and survives every merge.
        let created = render_book_page(&book(), "t1", None, &cfg());
        let id0 = highlight_id("one", "1");
        let edited = created.replace(
            &format!("> one [id: {}]", id0),
            &format!("> one [id: {}]\n\n## my heading", id0),
        );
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
            highlight_tag_prefix: "lib/".into(),
        };
        let page = render_book_page(&book(), "t", None, &c);
        assert_eq!(book_page_name(&book(), None, &c), "Library/Dune-Book-One");
        assert!(page.contains("tags: lib/kindle"));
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
    fn multi_author_splits_into_per_author_links() {
        let mut b = book();
        b.author = "J.R.R. Tolkien and Christopher Tolkien".into();
        let page = render_book_page(&b, "t", None, &cfg());
        assert!(
            page.contains("author: \"[[author/J.R.R. Tolkien]], [[author/Christopher Tolkien]]\"")
        );
        assert!(page.contains("## J.R.R. Tolkien, Christopher Tolkien"));
        let mut c = cfg();
        c.author_as_link = false;
        let plain = render_book_page(&b, "t", None, &c);
        assert!(plain.contains("author: \"J.R.R. Tolkien, Christopher Tolkien\""));
        let mut d = book();
        d.author = "A. W. (Aiden Wilson) Tozer".into();
        let plain = render_book_page(&d, "t", None, &c);
        assert!(plain.contains("author: \"A. W. (Aiden Wilson) Tozer\""));
    }

    #[test]
    fn page_name_collisions_disambiguate_by_asin() {
        assert_eq!(
            book_page_name(&book(), None, &cfg()),
            "Kindle/Dune-Book-One"
        );
        let other = Book {
            asin: "B2".into(),
            ..book()
        };
        let existing = "---\nasin: \"B1\"\n---\nbook body\n".to_string();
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
    fn dashboard_has_baked_queries_and_keeps_tail() {
        let data = DataFile {
            fetched_at: "2026-01-01T00:00:00Z".into(),
            source: DataFile::source_notebook(),
            books: vec![book()],
        };
        let page = render_dashboard(&data, Some("# Kindle\n\n%%\nrequire\n%%\n"), &cfg());
        assert!(page.starts_with(
            "# Kindle\n\nLast sync 2026-01-01T00:00:00Z — 1 books, 2 highlights.\n\n"
        ));
        // Library query: multi-field projection, ordered by last_annotated.
        assert!(page.contains("from p = index.pages(\"kindle/book\")"));
        assert!(page.contains("order by p.last_annotated desc nulls last"));
        assert!(page.contains("title = p.title"));
        assert!(page.contains("highlights = p.highlights"));
        // Color query over tag records; author query over page author field.
        assert!(page.contains("from t = index.tags()"));
        assert!(page.contains("where t.name:startsWith(\"kindle/\")"));
        assert!(page.contains("group by p.author"));
        // Static fallback rows render the book with its data.
        assert!(page.contains("| [[Kindle/Dune-Book-One]] | Frank Herbert | 2026-01-02 | 2 |"));
        assert!(page.contains("| [[author/Frank Herbert]] | 1 |"));
        assert!(page.contains("## All books\n\n- [[Kindle/Dune-Book-One]]\n"));
        // Every baked query is fenced and closed.
        assert_eq!(page.matches("<!--#lua").count(), 3);
        assert_eq!(page.matches("<!--/lua-->").count(), 3);
        assert!(page.contains("%%\nrequire\n%%\n"), "user tail preserved");
    }

    #[test]
    fn dashboard_query_follows_book_tag_preference() {
        let data = DataFile {
            fetched_at: "t".into(),
            source: DataFile::source_notebook(),
            books: vec![book()],
        };
        let c = FrontmatterConfig {
            book_tag: "reads/library".into(),
            ..cfg()
        };
        let page = render_dashboard(&data, None, &c);
        assert!(page.contains("index.pages(\"reads/library\")"));
    }

    #[test]
    fn dashboard_omits_color_section_when_prefix_empty() {
        let data = DataFile {
            fetched_at: "t".into(),
            source: DataFile::source_notebook(),
            books: vec![book()],
        };
        let mut c = cfg();
        c.highlight_tag_prefix = String::new();
        let page = render_dashboard(&data, None, &c);
        assert!(!page.contains("## Highlights by color"));
        assert!(!page.contains("index.tags()"));
    }

    #[test]
    fn page_ids_reads_anchors_from_a_rendered_page() {
        let page = render_book_page(&book(), "t", None, &cfg());
        let ids = page_ids(&page);
        assert_eq!(ids.len(), 2, "one id per block");
        assert_eq!(ids[0], highlight_id("one", "1"));
        assert_eq!(ids[1], highlight_id("two", "2"));
        // Idempotent: reading the merged page again gives the same set.
        let merged = render_book_page(&book(), "t2", Some(&page), &cfg());
        assert_eq!(page_ids(&merged), ids);
    }

    #[test]
    fn page_ids_handles_legacy_anchors_and_ignores_fences() {
        let text = "---\ntags: kindle/book\n---\n\n%%h1a2b3c4_l000456%%\n\n> quote [id: h9f8a7b6c_l000123]\n\n```\n[id: fake]\n```\n";
        let ids = page_ids(text);
        assert_eq!(
            ids,
            vec![
                "h1a2b3c4_l000456".to_string(),
                "h9f8a7b6c_l000123".to_string()
            ]
        );
    }
}
