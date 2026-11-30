---
description: Sync Kindle highlights into pages under the configured book folder
tags: [meta/library]
---

# KindleSync

Renders `read.amazon.com/notebook` highlight data (written by the host
`kindle-fetch-highlights` timer) into `Kindle/<Book>` pages. Run
`Kindle: Sync` from the command palette. Local edits win: an existing
`## <id>` block is preserved byte-for-byte, only new highlight ids are
appended, and ids removed on Amazon are never deleted here.

```space-lua
kindle = {}

config.define("kindle.bookPath", {
  description = "Page folder for synced Kindle book pages",
  type = "string",
  default = "Kindle",
})
config.define("kindle.dataPath", {
  description = "Space-relative path of the fetched highlights JSON",
  type = "string",
  default = ".kindle/kindle-highlights.json",
})
config.define("kindle.dashboardPage", {
  description = "Dashboard page listing synced books",
  type = "string",
  default = "Kindle",
})

-- ASCII punctuation becomes "-", separator runs collapse to one "-",
-- multibyte letters pass through, result capped at 80 bytes.
local function sanitize(title)
  local s = tostring(title or "")
  s = s:gsub("[/\\:,;%%?!%*()%[%]#&%=<>@'\"`~{}|]+", "-")
  s = s:gsub("%s+", "-")
  s = s:gsub("%-+", "-")
  s = s:gsub("^%-+", "")
  s = s:gsub("%-+$", "")
  if #s == 0 then
    s = "untitled"
  end
  if #s > 80 then
    s = s:sub(1, 80):gsub("%-+$", "")
  end
  return s
end

local function yaml_quote(value)
  return '"' .. tostring(value or ""):gsub("\\", "\\\\"):gsub('"', '\\"') .. '"'
end

local function load_data(path)
  if not space.fileExists(path) then
    return nil
  end
  local text = js.new(js.window.TextDecoder):decode(space.readFile(path))
  return js.tolua(js.window.JSON.parse(text))
end

-- "text" -> "fm" without fences, body (or nil, text) when no frontmatter.
local function split_frontmatter(text)
  local fm, body = text:match("^%-%-%-\n(.-)\n%-%-%-\n?(.*)$")
  if fm == nil then
    return nil, text
  end
  return fm, body
end

-- Line-anchored: delimit with \n so unanchored $ never crosses lines.
local function fm_field(fm, key)
  if not fm then
    return nil
  end
  local src = "\n" .. fm .. "\n"
  return (src:match("\n" .. key .. ':%s*"([^"]*)"\n')
    or src:match("\n" .. key .. ":%s*(.-)\n"))
end

-- Author as internal link; quoted so YAML keeps the wikilink literal.
local function author_link(name)
  local a = tostring(name or ""):gsub("^%s+", ""):gsub("%s+$", "")
  a = a:gsub("%[%[", ""):gsub("%]%]", ""):gsub("|", "-")
  if #a == 0 then
    return '""'
  end
  return '"[[author/' .. a .. ']]"'
end

local function render_fm(book, data, tags_line)
  return table.concat({
    "---",
    "bookTag: " .. yaml_quote(tags_line or "kindle/book"),
    "asin: " .. yaml_quote(book.asin),
    "title: " .. yaml_quote(book.title),
    "author: " .. author_link(book.author),
    "cover: " .. yaml_quote(book.cover_url),
    "last_annotated: " .. yaml_quote(book.last_annotated),
    "highlights: " .. tostring(book.highlights and #book.highlights or 0),
    "last_synced: " .. yaml_quote(data.fetched_at),
    "---",
    "",
    "# " .. (book.title or ""),
  }, "\n")
end

local function render_block(h)
  local parts = { "## " .. h.id, "", "> " .. (h.text or "") }
  if h.note and #h.note > 0 then
    parts[#parts + 1] = ""
    parts[#parts + 1] = h.note
  end
  return table.concat(parts, "\n")
end

-- body -> { head, blocks = {id -> text}, order = {ids in page order} }.
-- head is everything before the first "## <id>" block.
local function split_blocks(body)
  local lines = {}
  for line in (body .. "\n"):gmatch("([^\n]*)\n") do
    lines[#lines + 1] = line
  end
  local head, order, blocks = {}, {}, {}
  local i = 1
  while i <= #lines and not lines[i]:match("^## h[%w_]+$") do
    head[#head + 1] = lines[i]
    i = i + 1
  end
  while i <= #lines do
    local id = lines[i]:match("^## (h[%w_]+)$")
    local block = { lines[i] }
    i = i + 1
    while i <= #lines and not lines[i]:match("^## h[%w_]+$") do
      block[#block + 1] = lines[i]
      i = i + 1
    end
    if id then
      blocks[id] = table.concat(block, "\n"):gsub("\n+$", "")
      order[#order + 1] = id
    end
  end
  return {
    head = table.concat(head, "\n"):gsub("\n+$", ""),
    blocks = blocks,
    order = order,
  }
end

local function book_page_name(book)
  local name = config.get("kindle.bookPath") .. "/" .. sanitize(book.title)
  if space.pageExists(name) then
    local fm = split_frontmatter(space.readPage(name))
    local asin = fm_field(fm, "asin")
    if asin and book.asin and asin ~= book.asin then
      name = name .. "-" .. book.asin
    end
  end
  return name
end

-- Merge: existing block bodies win (local edits beat Amazon), new ids from
-- JSON append after the last block, ids gone from JSON stay.
local function sync_book(book, data)
  local name = book_page_name(book)
  if not space.pageExists(name) then
    local parts = { render_fm(book, data) }
    for _, h in ipairs(book.highlights or {}) do
      parts[#parts + 1] = render_block(h)
    end
    space.writePage(name, table.concat(parts, "\n\n") .. "\n")
    return
  end
  local fm, body = split_frontmatter(space.readPage(name))
  local parsed = split_blocks(body)
  local seen = {}
  for _, id in ipairs(parsed.order) do
    seen[id] = true
  end
  local parts = { render_fm(book, data, fm_field(fm, "bookTag") or "kindle/book") }
  if #parsed.head > 0 then
    parts[#parts + 1] = parsed.head
  end
  for _, id in ipairs(parsed.order) do
    parts[#parts + 1] = parsed.blocks[id]
  end
  for _, h in ipairs(book.highlights or {}) do
    if not seen[h.id] then
      parts[#parts + 1] = render_block(h)
    end
  end
  space.writePage(name, table.concat(parts, "\n\n") .. "\n")
end

function kindle.dashboard_text(data)
  local lines = {
    "# Kindle",
    "",
    '${widgets.commandButton "Kindle: Sync"}',
    "",
  }
  for _, book in ipairs(data.books or {}) do
    lines[#lines + 1] = "- [[" .. book_page_name(book) .. "]]"
  end
  lines[#lines + 1] = ""
  return table.concat(lines, "\n")
end

function kindle.sync()
  local data = load_data(config.get("kindle.dataPath"))
  if not data or not data.books then
    editor.flashNotification("Kindle sync: no data file", { error = true })
    return
  end
  local synced, failed = 0, 0
  for _, book in ipairs(data.books) do
    local ok, err = pcall(sync_book, book, data)
    if ok then
      synced = synced + 1
    else
      failed = failed + 1
      editor.flashNotification(
        "Kindle sync: " .. tostring(book.title) .. " failed: " .. tostring(err),
        { error = true }
      )
    end
  end
  local dashboard = config.get("kindle.dashboardPage")
  local tail = ""
  if space.pageExists(dashboard) then
    local current = space.readPage(dashboard)
    local pos = current:find("\n%%")
    if pos then
      tail = current:sub(pos)
    end
  end
  space.writePage(dashboard, kindle.dashboard_text(data) .. tail)
  local summary = "Kindle sync: " .. synced .. " book(s) synced"
  if failed > 0 then
    summary = summary .. ", " .. failed .. " failed"
  end
  editor.flashNotification(summary)
end

command.define({
  name = "Kindle: Sync",
  run = function()
    kindle.sync()
  end,
})

command.define({
  name = "Kindle: Sync: Show Dashboard",
  run = function()
    editor.navigate(config.get("kindle.dashboardPage"))
  end,
})
```
