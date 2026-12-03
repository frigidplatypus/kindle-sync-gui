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

const $ = <T extends HTMLElement>(id: string): T =>
  document.getElementById(id) as T;
const baseUrl = $<HTMLInputElement>("baseUrl");
const apiKey = $<HTMLInputElement>("apiKey");
const bookFolder = $<HTMLInputElement>("bookFolder");
const dashboardPage = $<HTMLInputElement>("dashboardPage");
const bookTag = $<HTMLInputElement>("bookTag");
const authorPrefix = $<HTMLInputElement>("authorPrefix");
const authorAsLink = $<HTMLInputElement>("authorAsLink");
const bookList = $<HTMLUListElement>("bookList");
const bookListEmpty = $("bookListEmpty");
const signInBtn = $<HTMLButtonElement>("signIn");
const refreshBtn = $<HTMLButtonElement>("refresh");
const testConnBtn = $<HTMLButtonElement>("testConn");
const startSyncBtn = $<HTMLButtonElement>("startSync");
const statusEl = $("status");
const dataInfoEl = $("dataInfo");
const lastSyncEl = $("lastSync");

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
  authorAsLink.checked = config.frontmatter.authorAsLink;
  lastSyncEl.textContent = config.ui.lastSyncAt
    ? `Last sync ${config.ui.lastSyncAt}: ${config.ui.lastSyncStatus ?? ""}`
    : "Never synced.";
}

function renderCache(snapshot: CacheSnapshot | null) {
  dataInfoEl.textContent = snapshot
    ? `Local data: ${snapshot.books.length} books, downloaded ${snapshot.fetchedAt}`
    : "No local data yet — sign in to download your notebook.";
  renderBooks(snapshot ? snapshot.books : []);
}

function renderBooks(books: { asin: string; title: string }[]) {
  bookList.textContent = "";
  bookListEmpty.style.display = books.length ? "none" : "";
  const selected = new Set(config.amazon.bookFilter);
  for (const book of books) {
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
}

function saveBooks() {
  const boxes = [...bookList.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')];
  if (boxes.length === 0) return;
  const all = boxes.filter((b) => b.checked);
  config.amazon.bookFilter =
    all.length === boxes.length ? [] : all.map((b) => b.dataset.asin!);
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
  const buttons = [signInBtn, refreshBtn, testConnBtn, startSyncBtn];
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
    setStatus("Re-downloading notebook (Amazon window opens briefly)…", "busy");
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
    lastSyncEl.textContent = `Last sync ${config.ui.lastSyncAt}: ok`;
    await persist();
  }).catch((err) => {
    setStatus(`Sync failed: ${err}`, "err");
    config.ui.lastSyncAt = new Date().toISOString();
    config.ui.lastSyncStatus = String(err);
    lastSyncEl.textContent = `Last sync ${config.ui.lastSyncAt}: ${err}`;
    void persist();
  })
);

for (const input of [
  baseUrl,
  apiKey,
  bookFolder,
  dashboardPage,
  bookTag,
  authorPrefix,
  authorAsLink,
]) {
  input.addEventListener("change", () => void persist());
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") (input as HTMLInputElement).blur();
  });
}

const boot = async () => {
  config = await invoke<AppConfig>("load_config");
  renderConfig();
  // The cache is authoritative launch to launch: the book list renders with
  // no Amazon contact, so a dead session can never empty the UI.
  renderCache(await invoke<CacheSnapshot | null>("cache_state"));
};
boot().catch((err) => setStatus(`Boot failed: ${err}`, "err"));
