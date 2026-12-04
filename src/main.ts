import { invoke } from "@tauri-apps/api/core";

interface SpaceConfig {
  baseUrl: string;
  apiKey: string;
}
interface FrontmatterConfig {
  bookFolder: string;
  dashboardPage: string;
  bookTag: string;
  authorPrefix: string;
  authorAsLink: boolean;
  highlightTagPrefix: string;
}
interface AppConfig {
  space: SpaceConfig;
  amazon: { bookFilter: string[] };
  frontmatter: FrontmatterConfig;
  ui: { lastSyncAt: string | null; lastSyncStatus: string | null };
}
interface CacheSnapshot {
  fetchedAt: string;
  books: { asin: string; title: string }[];
}
type SyncReport = {
  books: number;
  highlights: number;
  pages: number;
};
type CheckReport = {
  books: number;
  upToDate: number;
  missingPages: string[];
  behindPages: string[];
  stalePages: string[];
};

const $ = <T extends HTMLElement>(id: string): T =>
  document.getElementById(id) as T;
const baseUrl = $<HTMLInputElement>("baseUrl");
const apiKey = $<HTMLInputElement>("apiKey");
const bookFolder = $<HTMLInputElement>("bookFolder");
const dashboardPage = $<HTMLInputElement>("dashboardPage");
const bookTag = $<HTMLInputElement>("bookTag");
const authorPrefix = $<HTMLInputElement>("authorPrefix");
const authorAsLink = $<HTMLInputElement>("authorAsLink");
const highlightTagPrefix = $<HTMLInputElement>("highlightTagPrefix");
const bookList = $<HTMLUListElement>("bookList");
const bookListEmpty = $("bookListEmpty");
const bookListCount = $("bookListCount");
const bookSearch = $<HTMLInputElement>("bookSearch");
const headerInfo = $("headerInfo");
const signInBtn = $<HTMLButtonElement>("signIn");
const refreshBtn = $<HTMLButtonElement>("refresh");
const testConnBtn = $<HTMLButtonElement>("testConn");
const startSyncBtn = $<HTMLButtonElement>("startSync");
const checkBtn = $<HTMLButtonElement>("checkUpToDate");
const checkResultEl = $("checkResult");
const statusEl = $("status");

let config: AppConfig;
let busy = false;

function setStatus(msg: string, kind: "ok" | "err" | "busy" | "idle") {
  statusEl.textContent = msg;
  statusEl.className = kind === "idle" ? "" : kind;
}

function renderConfig() {
  baseUrl.value = config.space.baseUrl;
  apiKey.value = config.space.apiKey;
  bookFolder.value = config.frontmatter.bookFolder;
  dashboardPage.value = config.frontmatter.dashboardPage;
  bookTag.value = config.frontmatter.bookTag;
  authorPrefix.value = config.frontmatter.authorPrefix;
  highlightTagPrefix.value = config.frontmatter.highlightTagPrefix;
  authorAsLink.checked = config.frontmatter.authorAsLink;
  headerInfo.textContent = config.ui.lastSyncAt
    ? `Last sync ${config.ui.lastSyncAt}: ${config.ui.lastSyncStatus ?? ""}`
    : "Never synced.";
}

function renderCache(snapshot: CacheSnapshot | null) {
  allBooks = snapshot ? snapshot.books : [];
  renderBooks();
}

let allBooks: { asin: string; title: string }[] = [];

function renderBooks() {
  const query = bookSearch.value.trim().toLowerCase();
  const visible = query
    ? allBooks.filter((b) => (b.title || b.asin).toLowerCase().includes(query))
    : allBooks;
  bookList.textContent = "";
  bookListEmpty.style.display = allBooks.length ? "none" : "";
  bookListEmpty.textContent = query
    ? "No books match the search."
    : "No local data yet — sign in to download.";
  const selected = new Set(config.amazon.bookFilter);
  for (const book of visible) {
    const label = document.createElement("label");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = selected.size === 0 || selected.has(book.asin);
    box.dataset.asin = book.asin;
    box.addEventListener("change", () => {
      saveBooks();
    });
    label.append(box, ` ${book.title || book.asin}`);
    bookList.append(label);
  }
  const total = allBooks.length;
  bookListCount.textContent = total
    ? visible.length === total
      ? `${total} books`
      : `${visible.length} of ${total} books`
    : "";
}

function saveBooks() {
  // Checkboxes reflect the full selection, not just the filtered view.
  // Empty filter means "all selected" (the shipped shorthand); once any
  // box is unchecked the filter becomes explicit, so an empty filter can
  // never be confused with "nothing selected" again.
  const boxes = [...bookList.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')];
  if (boxes.length === 0) return;
  let selected = new Set(config.amazon.bookFilter);
  if (selected.size === 0) {
    // Shorthand: everything was selected; materialize it, then apply edits.
    selected = new Set(allBooks.map((b) => b.asin));
  }
  for (const box of boxes) {
    if (box.checked) selected.add(box.dataset.asin!);
    else selected.delete(box.dataset.asin!);
  }
  config.amazon.bookFilter =
    selected.size === allBooks.length ? [] : [...selected];
  void persist();
}

async function persist() {
  config.space.baseUrl = baseUrl.value.trim();
  config.space.apiKey = apiKey.value;
  config.frontmatter = {
    bookFolder: bookFolder.value.trim(),
    dashboardPage: dashboardPage.value.trim(),
    bookTag: bookTag.value.trim(),
    authorPrefix: authorPrefix.value.trim(),
    authorAsLink: authorAsLink.checked,
    highlightTagPrefix: highlightTagPrefix.value.trim(),
  };
  try {
    await invoke("save_config", { config });
  } catch (err) {
    setStatus(`Could not save config: ${err}`, "err");
  }
}

async function withBusy<T>(btn: HTMLButtonElement, label: string, fn: () => Promise<T>) {
  if (busy) return undefined as T;
  busy = true;
  const buttons = [signInBtn, refreshBtn, testConnBtn, startSyncBtn, checkBtn];
  const labels = new Map(buttons.map((b) => [b, b.textContent]));
  buttons.forEach((b) => (b.disabled = true));
  btn.textContent = label;
  try {
    return await fn();
  } finally {
    busy = false;
    for (const b of buttons) {
      b.disabled = false;
      b.textContent = labels.get(b) ?? null;
    }
  }
}

signInBtn.addEventListener("click", () =>
  withBusy(signInBtn, "Waiting for sign-in…", async () => {
    setStatus("Amazon window open — sign in there. The notebook downloads when the library loads.", "busy");
    const snapshot = await invoke<CacheSnapshot>("sign_in");
    renderCache(snapshot);
    setStatus(`Signed in. Downloaded ${snapshot.books.length} books to the local cache.`, "ok");
  }).catch((err) => setStatus(`Sign-in failed: ${err}`, "err"))
);

refreshBtn.addEventListener("click", () =>
  withBusy(refreshBtn, "Downloading…", async () => {
    setStatus("Re-downloading notebook (Amazon window stays open but is click-through — don't touch it)…", "busy");
    const snapshot = await invoke<CacheSnapshot>("refresh_data");
    renderCache(snapshot);
    setStatus(`Downloaded ${snapshot.books.length} books.`, "ok");
  }).catch((err) => setStatus(`Download failed: ${err}`, "err"))
);

testConnBtn.addEventListener("click", () =>
  withBusy(testConnBtn, "Testing…", async () => {
    await persist();
    const report = await invoke<string>("test_connection");
    setStatus(report, "ok");
  }).catch((err) => setStatus(`Connection failed: ${err}`, "err"))
);

startSyncBtn.addEventListener("click", () =>
  withBusy(startSyncBtn, "Syncing…", async () => {
    await persist();
    setStatus("Pushing local data to SilverBullet…", "busy");
    const report = await invoke<SyncReport>("start_sync");
    setStatus(
      `Synced ${report.books} books, ${report.highlights} highlights → ${report.pages} pages`,
      "ok"
    );
    config.ui.lastSyncAt = new Date().toISOString();
    config.ui.lastSyncStatus = "ok";
    headerInfo.textContent = `Last sync ${config.ui.lastSyncAt}: ok`;
    await persist();
  }).catch((err) => {
    setStatus(`Sync failed: ${err}`, "err");
    config.ui.lastSyncAt = new Date().toISOString();
    config.ui.lastSyncStatus = String(err);
    headerInfo.textContent = `Last sync ${config.ui.lastSyncAt}: ${err}`;
    void persist();
  })
);

checkBtn.addEventListener("click", () =>
  withBusy(checkBtn, "Checking…", async () => {
    setStatus("Comparing local cache with SilverBullet pages…", "busy");
    const report = await invoke<CheckReport>("check_up_to_date");
    const parts = [`${report.upToDate}/${report.books} up to date`];
    if (report.missingPages.length)
      parts.push(`${report.missingPages.length} missing: ${report.missingPages.join(", ")}`);
    if (report.behindPages.length)
      parts.push(`${report.behindPages.length} behind: ${report.behindPages.join(", ")}`);
    if (report.stalePages.length)
      parts.push(`${report.stalePages.length} stale: ${report.stalePages.join(", ")}`);
    const ok =
      report.missingPages.length === 0 &&
      report.behindPages.length === 0 &&
      report.stalePages.length === 0;
    checkResultEl.textContent = parts.join(" · ");
    setStatus(
      ok
        ? `All ${report.books} highlights are up to date in the space.`
        : `Sync needed: ${parts.slice(1).join("; ")}`,
      ok ? "ok" : "err"
    );
  }).catch((err) => {
    checkResultEl.textContent = "";
    setStatus(`Check failed: ${err}`, "err");
  })
);

const boot = async () => {
  config = await invoke<AppConfig>("load_config");
  renderConfig();
  // The cache is authoritative launch to launch: the book list renders with
  // no Amazon contact, so a dead session can never empty the UI.
  renderCache(await invoke<CacheSnapshot | null>("cache_state"));
};
boot().catch((err) => setStatus(`Boot failed: ${err}`, "err"));
