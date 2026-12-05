<!-- tailor:social-header:start -->
<p align="center">
  <a href="https://github.com/frigidplatypus/kindle-to-silverbullet"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/hero-dark.svg"><img src="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/hero-light.svg" alt="kindle-to-silverbullet"></picture></a>
</p>
<!-- tailor:social-header:end -->

<!-- tailor:social-links:start -->
<!-- tailor:social-links:end -->

<!-- tailor:social-community:start -->
<!-- tailor:social-community:end -->

# Kindle Sync (Tauri desktop)

Manual-launch desktop app: opens Amazon's Kindle notebook in a real WebKitGTK
webview (you sign in once; the persistent profile keeps the session), scrapes
highlights from the rendered DOM **once**, and keeps them in a local cache
(`app_data_dir/kindle-cache.json`) that survives restarts. Sync renders the
cache into markdown pages and writes them into a SilverBullet space over its
HTTP API — Sync never touches Amazon, so an expired session cannot block it.
Standalone: no space-side page, command, or Lua to install — SilverBullet
just receives markdown.

The Amazon webview is shown **only for login**; downloads run in the same
window but **click-through** (`set_ignore_cursor_events`): it stays mapped
(WebKitGTK defers JS in hidden windows) yet ignores every click, so you
cannot interact with it mid-scrape. It hides itself when the scrape ends —
if the compositor swallows the hide, the app retries and logs loudly.
The main window is preferences + cache status + sync.

## Why a webview, not cookies

Amazon's notebook demands auth ≤1 h old and re-auth is captcha/webauthn gated
outside a real browser engine — a cookie jar + `requests` pipeline rots within
the hour. The WebKit profile (`app_local_data_dir/amazon-profile`) **is** the
session (its cookie jar persists across launches); the app scrapes the
rendered DOM, never a cookie export.

## Requirements

- SilverBullet server **≥ 2.11.0** (3.x recommended) — the app requires ETag
  conditional writes on `/.fs/` (2.11.0 added `ETag`/`X-Content-Revision`/
  `If-Match` → 412; older servers ignore preconditions and sync aborts with an
  upgrade message rather than risk clobbering edits).
- A SilverBullet API key (Bearer auth; basic auth 302s).

The space URL + API key are the only external inputs; everything about how
pages are written — folder, dashboard, tags, author links — is an
app-side preference (below). No space-side configuration, ever.

## How sync writes pages

Per page: GET `/.fs/<page>.md` → merge locally → `PUT` with `If-Match`
(carries `X-SilverBullet-Revision`; SB 3.x rejects its `ETag`).
Your edits win — an existing `%%<id>%%` block body is never rewritten; new
highlights append after the last block; highlights removed on Amazon stay in
your page. Any prose you add before the first block is preserved. A read-back
hash check fails the sync loudly if the
bytes that landed differ. Conflicts (412) re-merge up to five times.

A page mirror lands at `app_data_dir/pages/` for inspection; the space is the
source of truth (merges read it back, so space-side edits are never lost).

## Check that the space is up to date

"Check up to date" (button next to Sync) reads every book page back from the
space and compares its `[id: …]` anchors against the local cache. It is
read-only — no writes. Per book it reports one of:

- **missing** — the page doesn't exist in the space yet (never synced);
- **behind** — the cache has highlight ids the page lacks (Sync would append
  them);
- **stale** — the page's `last_synced` frontmatter is older than the cache's
  `fetched_at` (the page predates your latest download);
- otherwise **up to date**.

The summary lists every non-up-to-date book by title; an all-clear means the
space already holds every cached highlight.

## Migrate from the timer-based predecessor

Predecessor: `silverbullet_kindle_sync` (systemd `kindle-sync-fetch.timer` +
headless fetcher + `Library/user/KindleSync.md` space page).

1. Disable the old timer before the app writes the same pages — two writers
   is the one thing that will lose notes:
   `systemctl --user disable --now kindle-sync-fetch.timer`.
2. Remove `Library/user/KindleSync.md` (and the `Kindle: Sync` commands) from
   the space — its data file and settings are gone; your `Kindle/<Book>`
   pages stay and merge seamlessly (same highlight ids, now comment anchors).
3. If the space still has `.kindle/kindle-highlights.json`, delete it; the
   app never reads or writes it.
4. Sign in once in the app ("Sign in to Amazon" — the window hides itself
   when the library loads), set the space URL + API key, Sync.

## Frozen contracts (drift eats user notes)

- Highlight id: `"h" + sha1(text_utf8).hex[:8] + "_l" + position(6d)` with
  `position = re.sub(r"\D","",location or page or seq)` → `int(...):06d`,
  empty → `"000000"`. Port byte-exact from the predecessor
  (`fetcher/kindle_fetch_highlights.py::highlight_id`); Rust tests pin it.
- Block anchor `^%%(h[0-9a-f]{8}_l\d{6})%%$` — merge key, never configurable;
  locator heading `### (Page|Location) <n>` follows it when Amazon provides
  numbers (page when distinct from location, location labeled honestly
  otherwise). `## h…` heading anchors no longer split blocks.
- Page frontmatter keys (`tags`, `asin`, `title`, `author`, `cover`,
  `last_annotated` (normalized to `YYYY-MM-DD` so SilverBullet indexes it as a
  date), `highlights`, `last_synced`) and page path
  `Kindle/<sanitize(title)>` are rendered by `src-tauri/src/pages.rs`; its
  tests pin byte-stable re-render. `tags` (default `kindle/book`, bare
  space-separated per the SB Frontmatter docs) makes every book page
  queryable as `#kindle/book`; it's editable in the preferences pane.
- Page head: `# <title>`, `![cover](<cover_url>)` (when present), `## <author>`
  (when present), each separated by a blank line. Strip-on-merge removes only
  the exact head lines we render; anything you add survives.
- Highlight blocks: `> text [id: <id>]` anchor line (merge key), optional
  `### Page N|Location N` locator, optional note, optional standalone
  `#kindle/<color>` tag paragraph (Amazon highlight color → queryable
  hashtag; `highlightTagPrefix` empty disables). Your own `#tag`
  lines are free text and survive every sync.
- Internal scrape shape: `fixtures/kindle-highlights.sample.json`
  (`fetched_at`, `source:"read.amazon.com/notebook"`,
  `books[].{asin,title,author,cover_url,last_annotated,highlights[].{id,text,note,location,page,color}}`,
  nulls stay null) — no longer serialized into the space.

Scrape selectors mirror the predecessor `SELECTORS` block one-to-one (Rust
consts in `src-tauri/src/amazon.rs`); Amazon DOM drift fails loud (error
toast + nonzero result), never silently truncates.

## Config

App-owned JSON at `app_config_dir/config.json`, edited in the preferences
pane (saved on blur/Enter, loaded at launch — space URL + API key included,
you never retype them). Wire format is camelCase; saved values are
canonicalized (URL scheme defaulted `localhost*` → `http` else `https`,
path prefix kept, slashes trimmed; older snake_case files still load):

```json
{
  "space": { "baseUrl": "https://notes.example.com/notes", "apiKey": "…" },
  "amazon": { "bookFilter": [] },
  "frontmatter": {
    "bookFolder": "Kindle",
    "dashboardPage": "Kindle",
    "bookTag": "kindle/book",
    "authorPrefix": "author/",
    "authorAsLink": true,
    "highlightTagPrefix": "kindle/"
  },
  "ui": { "lastSyncAt": null, "lastSyncStatus": null }
}
```

## Querying your highlights (SilverBullet side)

Everything the app writes is indexed by SilverBullet's Object Index — no
space-side configuration needed. Paste these into any page (`${…}` blocks):

```space-lua
-- Every synced book page (the book tag from your preferences)
${query[[from p = index.pages("kindle/book") order by p.name select p.name]]}

-- All pages with a yellow highlight (per-highlight color tags; the hashtag
-- is indexed as a tag record, not as a paragraph — tag-only paragraphs are
-- skipped by the Object Index)
${query[[from t = index.tags() where t.name == "kindle/yellow" select t.page]]}

-- Books annotated in 2026 (last_annotated is an indexed date)
${query[[from p = index.pages("kindle/book") where p.last_annotated >= "2026-01-01" select p.title]]}
```

The dashboard page (`Kindle` by default) carries **baked** live queries —
the library table (title/author/annotated/highlights, newest first), the
color breakdown (tag records under the prefix), and the author rollup —
each rendering in SilverBullet and staying readable as a plain table in
GitHub/other renderers (Baked Sections). Below them, a static `## All
books` link list is the fallback.

`bookFilter: []` = all books; non-empty = only listed asins.
`bookTag`/`authorPrefix`/`authorAsLink` apply to newly created pages — existing
pages keep their own tag. `highlightTagPrefix` (empty = off) prefixes the
Amazon highlight color as a queryable hashtag (`#kindle/yellow`).
The profile dir (`app_local_data_dir/amazon-profile`) is the session and is
not configurable.

## Debugging (CLI launches)

stderr, standard levels, gated by `KYNC_LOG=error|warn|info|debug` (default
`info`; the GUI bundle has no console, so this is for `cargo tauri dev` /
binary launches): `info` = boot dirs, cache state, download/push counts;
`warn` = session expiry, 412 re-merges, corrupt cache; `error` = hard sync/
launch failure; `debug` = ready-probe URLs, per-book scrape, per-page pushes.
Example: `KYNC_LOG=debug nix develop -c cargo tauri dev`.

## Build

```sh
nix build                                        # packaged binary (WebKitGTK stack)
nix build .#packages.x86_64-linux.appimage       # self-contained AppImage
nix develop -c cargo tauri build --no-bundle     # smoke build in dev shell
```

The AppImage bundles the binary, all shared libraries (WebKitGTK, GTK, etc.),
and a pinned type-2 runtime. Run it directly: `./result/bin/*.AppImage` or
extract with `--appimage-extract`. No installation needed.

Under NixOS/Wayland, WebKitGTK may need a blank-window workaround:
`WEBKIT_DISABLE_COMPOSITING_MODE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1`
(the dev shell exports both already).

## Release

Push a tag matching `v*` (e.g. `v0.1.0`) to trigger the GitHub Actions
workflow, which builds the AppImage on `ubuntu-24.04` and attaches it to the
release. The workflow uses Nix for reproducible builds; no external tooling
is installed on the runner beyond Nix itself.

## Verify (dev loop, from repo root)

1. `nix flake check && nix build` → binary launches.
2. `cd src-tauri && cargo test` — `highlight_id` byte-equal to the predecessor
   algorithm; `pages` merge byte-stable across re-renders.
3. Launch app → sign in once → quit → relaunch → "Sign in" lands on the
   library without a login form (profile persistence). Sync →
   `app_data_dir/pages/Kindle/*.md` exist with `> … [id: h[0-9a-f]{8}_l\d{6}]`
   anchors and `#kindle/<color>` tag paragraphs; run again → pages
   byte-stable except `last_synced`.
4. Space side: `Kindle/<Book>` pages are plain markdown — edit a quote,
   re-sync → your quote byte-stable, `last_synced` advanced, no duplicated
   `# <title>`.
5. SilverBullet: open the dashboard page — the baked query table lists the
   book pages; `index.pages("kindle/book")` in any page returns them;
   `index.tags()` filtered by `kindle/yellow` returns the yellow highlights.

<!-- tailor:social-stats:start -->
<p align="center">
  <a href="https://github.com/frigidplatypus/kindle-to-silverbullet/pulse"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/stats-dark.svg"><img src="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/stats-light.svg" alt="kindle-to-silverbullet statistics"></picture></a>
</p>
<!-- tailor:social-stats:end -->

<!-- tailor:social-packages:start -->
<!-- tailor:social-packages:end -->

<!-- tailor:social-sponsors:start -->
<!-- tailor:social-sponsors:end -->

<!-- tailor:social-demo:start -->
<!-- tailor:social-demo:end -->

<!-- tailor:social-stars:start -->
<p align="center">
  <a href="https://github.com/frigidplatypus/kindle-to-silverbullet"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/stars-dark.svg"><img src="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/stars-light.svg" alt="kindle-to-silverbullet star history"></picture></a>
</p>
<!-- tailor:social-stars:end -->

<!-- tailor:social-contributors:start -->
<p align="center">
  <a href="https://github.com/frigidplatypus/kindle-to-silverbullet/graphs/contributors"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/contributors-dark.svg"><img src="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/contributors-light.svg" alt="kindle-to-silverbullet contributors"></picture></a>
</p>
<!-- tailor:social-contributors:end -->

<!-- tailor:social-footer:start -->
<p align="center">
  <a href="https://tailor.wimpys.world"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/footer-dark.svg"><img src="https://raw.githubusercontent.com/frigidplatypus/kindle-to-silverbullet/social-assets/footer-light.svg" alt="Fitted by Tailor"></picture></a>
</p>
<!-- tailor:social-footer:end -->
