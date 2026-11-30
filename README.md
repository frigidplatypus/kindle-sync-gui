# Kindle Sync (Tauri desktop)

Manual-launch desktop app: opens Amazon's Kindle notebook in a real WebKitGTK
webview (you sign in once; the persistent profile keeps the session), scrapes
highlights from the rendered DOM, and pushes `kindle-highlights.json` into a
SilverBullet space over its HTTP API. A SilverBullet-side Space Lua page
(`library/KindleSync.md`) renders the data file into `Kindle/<Book>` pages on
the user-commanded `Kindle: Sync`.

The Amazon webview is shown **only for login**. The main window is the
preferences + sync-action pane; scraping afterwards runs in a hidden webview.

## Why a webview, not cookies

Amazon's notebook demands auth ≤1 h old and re-auth is captcha/webauthn gated
outside a real browser engine — a cookie jar + `requests` pipeline rots within
the hour. The WebKit profile (`app_local_data_dir/amazon-profile`) **is** the
session; the app scrapes the rendered DOM, never a cookie export.

## Requirements

- SilverBullet server **≥ 2.11.0** — the app requires ETag conditional writes
  on `/.fs/` (2.11.0 added `ETag`/`X-Content-Revision`/`If-Match` → 412; older
  servers ignore preconditions and sync aborts with an upgrade message rather
  than risk clobbering edits).
- On SilverBullet **≥ 2.12.1** dot-prefixed paths are refused on `/.fs/`:
  keep the data path dotless (default `kindle/kindle-highlights.json`).
  Old spaces using `.kindle/kindle-highlights.json` work only on 2.11.x.
- A SilverBullet API key (Bearer auth; basic auth 302s).

## Migrate from the timer-based predecessor

Predecessor: `silverbullet_kindle_sync` (systemd `kindle-sync-fetch.timer` +
headless fetcher).

1. Disable the old timer before the app pushes the same space — two writers on
   one data file is the one thing that will lose notes:
   `systemctl --user disable --now kindle-sync-fetch.timer`.
2. Upgrade the space to SilverBullet ≥ 2.11.0 (see Requirements).
3. Install `library/KindleSync.md` as
   `Library/user/KindleSync.md` in the space — it is byte-identical to the
   predecessor's page, so the merge contract (block anchors
   `^## (h[0-9a-f]{8}_l\d{6})$`, frontmatter keys, blank-line-between-blocks)
   is unchanged: existing `Kindle/<Book>` pages and your note edits keep
   merging exactly as before.
4. Set `kindle.dataPath` in the Space's settings to the app's data path
   (default `kindle/kindle-highlights.json`) if the space previously used
   `.kindle/kindle-highlights.json`.
5. Sign in once in the app ("Sign in to Amazon" — the window hides itself when
   the library loads), set the space URL + API key, Sync.

The predecessor repo stays available; its fetcher/timer path remains only for
spaces the app can't reach (servers < 2.11.0).

## Frozen contracts (drift eats user notes)

- Highlight id: `"h" + sha1(text_utf8).hex[:8] + "_l" + position(6d)` with
  `position = re.sub(r"\D","",location or page or seq)` → `int(...):06d`,
  empty → `"000000"`. Port byte-exact from the predecessor
  (`fetcher/kindle_fetch_highlights.py::highlight_id`); Rust tests pin it.
- Block anchor `^## (h[0-9a-f]{8}_l\d{6})$` — merge key, never configurable.
- Data schema and book-page frontmatter keys (`bookTag`, `asin`, `title`,
  `author`, `cover`, `last_annotated`, `highlights`, `last_synced`) are the
  merge contract in `library/KindleSync.md`, which ships verbatim — do not
  edit its Lua.
- Data shape: `fixtures/kindle-highlights.sample.json`
  (`fetched_at`, `source:"read.amazon.com/notebook"`,
  `books[].{asin,title,author,cover_url,last_annotated,highlights[].{id,text,note,location,page,color}}`,
  nulls stay null).

Scrape selectors mirror the predecessor `SELECTORS` block one-to-one (Rust
consts in `src-tauri/src/amazon.rs`); Amazon DOM drift fails loud (error
toast + nonzero result), never silently truncates.

## Config

App-owned JSON at `app_config_dir/config.json` (GUI-editable; saved on blur /
Enter, loaded at start; never the tauri store):

```json
{
  "space": { "baseUrl": "http://localhost:3002", "apiKey": "…", "dataPath": "kindle/kindle-highlights.json" },
  "amazon": { "bookFilter": [] },
  "ui": { "lastSyncAt": null, "lastSyncStatus": null }
}
```

`bookFilter: []` = all books; non-empty = only listed asins. The profile dir
(`app_local_data_dir/amazon-profile`) is the session and is not configurable.

## Build

```sh
nix build                 # packaged binary (WebKitGTK stack, see flake.nix)
nix develop -c cargo tauri build --no-bundle   # smoke build in dev shell
```

Under NixOS/Wayland, WebKitGTK may need a blank-window workaround:
`WEBKIT_DISABLE_COMPOSITING_MODE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1`
(the dev shell exports both already).

## Verify (dev loop, from repo root)

1. `nix flake check && nix build` → binary launches.
2. `cd src-tauri && cargo test` — `highlight_id` byte-equal to the predecessor
   algorithm; id stability on fixture inputs.
3. Launch app → sign in once → quit → relaunch → "Sign in" lands on the
   library without a login form (profile persistence). Sync →
   `app_data_dir/kindle-highlights.json`: `jq '.books|length'` > 0, ids
   `^h[0-9a-f]{8}_l[0-9]{6}$`; run again → diff empty (byte-stable ids).
4. Space renders: install the library page, `Kindle: Sync` → `Kindle/<Book>`
   pages; edit a quote → re-push + `Kindle: Sync` → quote byte-stable,
   `last_synced` advanced, anchors unchanged.
