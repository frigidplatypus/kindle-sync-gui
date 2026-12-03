# kindle-sync-gui — Tauri desktop Kindle→SilverBullet sync (clean implementation plan)

## Context & lineage

Manual-launch desktop app: opens Amazon's Kindle notebook in a real webview,
scrapes highlights, renders markdown pages locally, and writes those pages
straight into a SilverBullet space over its HTTP API. Replaces the
systemd-timer/headless-fetcher design, whose session model was measured and
found unusable headless (see "Session ground truth").

Predecessor repo: `github:frigidplatypus/silverbullet-kindle-sync` (Nix flake:
python fetcher, home-manager/NixOS modules, Space Lua library page). The fetch
*logic* (selectors, ids) moves over verbatim as verified assets; the
timer/module layer is dropped — the app owns config now (preferences pane, not
Nix options).

SUPERSEDED (2026-11-30, user direction): the plan below ships DATA
(`.kindle/kindle-highlights.json` + space-side `Library/user/KindleSync.md`
rendering). The shipped app is STANDALONE instead: rendering/merge lives in
`src-tauri/src/pages.rs` (ported from the predecessor Lua, byte-stable), and
the app writes `Kindle/<Book>` + `Kindle` pages directly via `/.fs/`. No
space-side page, command, settings, or JSON. Frozen contracts (ids, anchors,
frontmatter keys) are unchanged; the Lua page is deleted from this repo.

## Session ground truth (measured 2026-11-30 — do not re-litigate)

Amazon `read.amazon.com/notebook` session model, probed against a live export:
- notebook demands auth ≤1 h old (`openid.pape.max_auth_age=3600`); the auth
  clock starts at the last real sign-in, not at cookie export
- re-auth is silent ONLY inside a real browser engine: 302 → `/ap/signin`
  serves a captcha'd form; the openid form is passkey/webauthn-gated
  (`webAuthnChallengeIdForAutofill`, `workflowState`); `/ax/claim` is JS-only
- therefore: `requests`+cookie-file CANNOT sustain the session (every chain
  dies at signin/claim). Any browser engine (Tauri WebKitGTK, Electron) CAN —
  human signs in once, engine handles all silent renewal + rotation
- cookie values (`session-id` etc.) are httpOnly → read the RENDERED PAGE from
  inside the webview (predecessor: hadynz `loadRemoteDom.ts` = Electron
  `executeJavaScript("document.body.innerHTML")`), never a cookie jar export

## Architecture

```
WebView(read.amazon.com/notebook, persisted profile)   ← login once, human-driven
  │ evaluate_js: outerHTML per page (library + highlight pages)
  ▼
Rust: selectors → Book/Highlight structs → stable ids
  ▼
kindle-highlights.json (schema below, atomic)
  ▼
PUT <space>/.fs/.kindle/kindle-highlights.json   Authorization: Bearer <apiKey>
  ▼
SilverBullet: user runs `Kindle: Sync` (Space Lua lib) → Kindle/<Book>.md pages
```

## Repo layout (new repo, e.g. `kindle-sync-gui`)

```
src/                      # Svelte/TS frontend (preferences pane, book list, sync button)
src-tauri/                # Rust backend
  src/                    # main.rs, amazon.rs (webview scrape), sb.rs (PUT), model.rs, config.rs
  tauri.conf.json         # identifier, windows; persistent data dir for profile
Cargo.toml / Cargo.lock   # scraper (selectors), serde, sha1, reqwest (push side)
flake.nix                 # packages + devShell; modeled on ~/development/nix/nix_packages/outl-dev
library/KindleSync.md     # copied from predecessor — the render/merge contract
fixtures/kindle-highlights.sample.json   # schema fixture (copy + extend)
README.md
```

## Config (app-owned, JSON in tauri `app_config_dir`, GUI-editable)

```json
{
  "space": { "baseUrl": "https://notes.example.ts.net/notes", "apiKey": "<SB_AUTH_TOKEN>" },
  "amazon": { "profileDir": "<tauri data_dir>/amazon-profile", "bookFilter": [] },
  "output": { "dataPath": ".kindle/kindle-highlights.json", "mode": "api" },
  "frontmatter": {
    "bookFolder": "Kindle",
    "authorPagePrefix": "author/",
    "fields": ["asin","title","author","cover","last_annotated","highlights","last_synced"],
    "authorAsLink": true
  }
}
```

Preferences pane = these fields + "Sign in to Amazon" button (opens webview,
verifies `kp-notebook-library-each-book` present) + "Test connection" (GET
`<base>/.ping` + `/.fs/` probe) + last-sync status. No Nix module config;
modules in the old repo become optional install only (README says which units
to disable). `frontmatter` customizes PRESENTATION only — never the frozen
contract below.

## Frozen contracts (shared with library/KindleSync.md — drift eats user notes)

**FROZEN (do not make configurable):**
- highlight id: `"h" + sha1(text_utf8).hex[:8] + "_l" + position(6d)`;
  position = `location` else `page` else sequential index within the book
- block anchor: `^## (h[0-9a-f]{8}_l\d{6})$` — merge splits on this
- data schema (below), `bookTag`/`asin` frontmatter keys, one blank line
  between blocks, path `<space>/.kindle/kindle-highlights.json`

**Configurable via frontmatter pane (presentation only, render-side in the Lua
lib reads them OR the app post-renders — pick ONE side; recommend: app writes
the richer data file, the Lua page template stays the single renderer, pane
edits a copy of the page template with a preview)**

## Scraping (selectors verified against hadynz/obsidian-kindle-plugin; port
1:1 from predecessor `fetcher/kindle_fetch_highlights.py` SELECTORS block)

- library: GET notebook in webview → `.kp-notebook-library-each-book`
  (`id`=asin), `h2.kp-notebook-searchable` title, `p.kp-notebook-searchable`
  author (strip `.*: `), `.kp-notebook-cover-image[src]` (`._S[XY]\d+_` →
  `._SX1024_`), `input[id^="kp-notebook-annotated-date"]` value
- highlights per book, paginated: navigate webview to
  `notebook?asin=<asin>&contentLimitState=<s>&token=<t>` (first page empty);
  `.a-row.a-spacing-base` rows: `#highlight` text (collapse ws), `#note`
  innerHTML (`<br>`→\n, strip tags), `#kp-annotation-location` value,
  trailing `\d+` of `#annotationNoteHeader`, `kp-notebook-highlight-(\w+)`
  class; stop when `.kp-notebook-annotations-next-page-start` value empty;
  skip rows with empty text AND note
- capture via `evaluate_js` on each navigation (return `outerHTML`), poll for
  ready selector, ≥500 ms between navigations; DOM drift fails loud (exit
  nonzero + toast), never silent truncation

## Data schema (= fixtures/kindle-highlights.sample.json)

```json
{ "fetched_at": "…Z", "source": "read.amazon.com/notebook",
  "books": [{ "asin","title","author","cover_url","last_annotated",
    "highlights": [{ "id","text","note","location","page","color" }] }] }
```

## Push (SilverBullet HTTP API — no plugs, no pages touched)

- auth: `Authorization: Bearer <SB_AUTH_TOKEN>` (server static token,
  `SB_AUTH_TOKEN` env; basic-auth gets 302 — token only)
- `PUT <base>/.fs/<dataPath>` body = JSON bytes, `Content-Type: application/json`
- honor `ETag`/`If-Match` conditional write (fetch first, write on match,
  retry once on 412); verify 200/201 + `GET` read-back hash
- done state: toast "open SilverBullet → Kindle: Sync" (page render stays
  user-commanded; merge/preserve-notes lives in the Lua lib, unchanged)

## Nix packaging

Derivation from `~/development/nix/nix_packages/outl-dev/flake.nix` patterns:
rustPlatform (or crane) + native buildInputs `gtk3 webkitgtk glib pkg-config
libsoup` + `custom-protocol` feature + tauri.conf.json-driven desktop ids
(identifier/productName/MIME at build time). Frontend via npmDepsHash or
copying node result. `cargoHash`/`npmDepsHash` seeded empty, filled by
nix-prefetch. Dev shell: same native libs + `cargo tauri-cli nodejs`.
`cargo tauri build` once with `--no-bundle` as smoke.

## Verification

1. `nix build` → binary launches on p5810 (Wayland/X11 — check WebKitGTK
   dmabud/offscreen flags under the session in use)
2. Amazon: sign in once → relaunch → still signed (profile persistence =
   THE build risk, verify first); sync → JSON, `jq '.books|length'` > 0,
   ids match `^h[0-9a-f]{8}_l\d{6}$`, twice-run ids byte-stable
3. Push: test space `http://localhost:3002` (token `silverbullet`, space
   `/home/justin/development/silverbullet_testing/space`): PUT lands, read-back
   hash equal; 412 retry path exercised with concurrent write
4. Render: that space has `Library/user/KindleSync.md` (copy `library/`);
   `Kindle: Sync` → dash-named pages, edited quote survives re-push (edit a
   quote, re-push, `Kindle: Sync` — quote unchanged, `last_synced` advanced)
5. Prefs: baseUrl/apiKey edit round-trips through app restart (config in
   app_config_dir, not store); authorPagePrefix change alters rendered pages,
   NEVER alters data file or `## h…_l…` anchors

## Contingencies

- WebKit profile persistence broken → explicit `data_directory` under
  app local-data dir; if still broken, keep login state via
  `window.eval("document.cookie")` no — httpOnly → re-evaluate engine choice
  (tauri wry webkit2gtk profile dir is supported; this is verification, not hope)
- Bearer token rejected on prod → confirm server's token, not app bug; SB has
  no per-user keys (README documents token file → sops optional)
- Amazon DOM drift → selectors in one Rust const block mirror Python's;
  loud failure path already specced
- old-repo timer units on same space → README: disable
  `kindle-sync-fetch.timer` before app pushes the same space, else two writers
- predecessor repo after this: READMEs + library page + fixtures remain; mark
  fetcher/modules legacy (timer path kept only for spaces the app can't reach)
