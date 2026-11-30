import { invoke } from "@tauri-apps/api/core";

interface SpaceConfig {
  baseUrl: string;
  apiKey: string;
  dataPath: string;
}
interface AppConfig {
  space: SpaceConfig;
  amazon: { bookFilter: string[] };
  ui: { lastSyncAt: string | null; lastSyncStatus: string | null };
}
interface LibraryBook {
  asin: string;
  title: string;
  author: string;
}
type SyncReport = {
  books: number;
  highlights: number;
  dataPath: string;
  bytes: number;
};

const $ = <T extends HTMLElement>(id: string): T =>
  document.getElementById(id) as T;
const baseUrl = $<HTMLInputElement>("baseUrl");
const apiKey = $<HTMLInputElement>("apiKey");
const dataPath = $<HTMLInputElement>("dataPath");
const bookList = $<HTMLUListElement>("bookList");
const bookListEmpty = $("bookListEmpty");
const signInBtn = $<HTMLButtonElement>("signIn");
const testConnBtn = $<HTMLButtonElement>("testConn");
const startSyncBtn = $<HTMLButtonElement>("startSync");
const statusEl = $("status");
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
  dataPath.value = config.space.dataPath;
  lastSyncEl.textContent = config.ui.lastSyncAt
    ? `Last sync ${config.ui.lastSyncAt}: ${config.ui.lastSyncStatus ?? ""}`
    : "Never synced.";
}

function renderBooks(books: LibraryBook[]) {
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
  config.space.dataPath = dataPath.value.trim() || "kindle/kindle-highlights.json";
  try {
    await invoke("save_config", { config });
  } catch (err) {
    setStatus(`Could not save config: ${err}`, "err");
  }
}

async function withBusy<T>(btn: HTMLButtonElement, label: string, fn: () => Promise<T>) {
  if (busy) return undefined as T;
  busy = true;
  const buttons = [signInBtn, testConnBtn, startSyncBtn];
  buttons.forEach((b) => (b.disabled = true));
  btn.textContent = label;
  try {
    return await fn();
  } finally {
    busy = false;
    buttons.forEach((b) => (b.disabled = false));
    signInBtn.textContent = "Sign in to Amazon";
    testConnBtn.textContent = "Test connection";
    startSyncBtn.textContent = "Sync now";
  }
}

signInBtn.addEventListener("click", () =>
  withBusy(signInBtn, "Waiting for sign-in…", async () => {
    setStatus("Amazon window open — sign in there. It hides itself when the library loads.", "busy");
    const books = await invoke<LibraryBook[]>("sign_in");
    renderBooks(books);
    setStatus("Signed in. Library loaded.", "ok");
  }).catch((err) => setStatus(`Sign-in failed: ${err}`, "err"))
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
    setStatus("Scraping Kindle notebook…", "busy");
    const report = await invoke<SyncReport>("start_sync");
    setStatus(
      `Synced ${report.books} books, ${report.highlights} highlights → ${report.dataPath} (${report.bytes} B)`,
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

for (const input of [baseUrl, apiKey, dataPath]) {
  input.addEventListener("change", () => void persist());
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") (input as HTMLInputElement).blur();
  });
}

const boot = async () => {
  config = await invoke<AppConfig>("load_config");
  renderConfig();
};
boot().then(() => {
  // Library list requires a live session; probe cheaply so checkboxes appear
  // without an explicit sign-in when the profile is already logged in.
  invoke<LibraryBook[]>("library_books")
    .then((books) => renderBooks(books))
    .catch(() => renderBooks([]));
});
