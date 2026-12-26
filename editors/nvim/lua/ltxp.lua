--- Neovim client for `ltxp`, the instant LaTeX preview language server.
--- Nothing starts on its own: `:LtxpPreview` starts ltxp for the current TeX buffer and opens
--- the preview; `:LtxpStop` stops it; `:LtxpLog` opens the latest LaTeX log; `:LtxpSync [on|off]`
--- toggles the preview following the cursor. Options for `setup`:
--- `{ cmd = { "/path/to/ltxp" }, cursor_delay_ms = 100 }`.
local M = { configured = false, opts = {}, sync = true }

--- By client id, the folder whose TeX buffers that client previews.
local scopes = {}
--- By client id, the main file it previews, once it has said.
local mains = {}

local TEX_FT = { tex = true, plaintex = true, latex = true }

local get_clients = vim.lsp.get_clients or vim.lsp.get_active_clients

--- Neovim before 0.11 binds the client to each method already.
local function call(client, method, ...)
  if vim.fn.has("nvim-0.11") == 0 then return client[method](...) end
  return client[method](client, ...)
end

local function client_for(buf)
  return get_clients({ bufnr = buf, name = "ltxp" })[1]
end

local function notify_cursor(buf)
  if not M.sync then return end
  local client = client_for(buf)
  if not client then return end
  call(client, "notify", "ltxp/cursor", vim.lsp.util.make_position_params(0, client.offset_encoding))
end

--- Whose paper `buf` is, as `client` sees it: calls `on_reply(err, reply)` with `{ url, main }`,
--- or `{ otherMain }` if that paper is not the one `client` previews.
local function ask(client, buf, on_reply)
  local args = { vim.uri_from_bufnr(buf) }
  call(client, "request", "workspace/executeCommand", { command = "ltxp.previewUrl", arguments = args }, on_reply)
end

--- Moves `buf` to the client previewing `main`; returns it, or nil if none does.
local function move(buf, main)
  for id, its_main in pairs(mains) do
    local client = its_main == main and vim.lsp.get_client_by_id(id)
    if client then
      local old = client_for(buf)
      if old then vim.lsp.buf_detach_client(buf, old.id) end
      vim.lsp.buf_attach_client(buf, id)
      return client
    end
  end
end

--- Moves the attached `buf` to another client if that one previews its paper.
local function rehome(buf)
  local client = client_for(buf)
  if not client or vim.tbl_count(scopes) < 2 then return end
  ask(client, buf, function(err, reply)
    if not err and type(reply) == "table" and reply.otherMain and client_for(buf) == client then
      move(buf, reply.otherMain)
    end
  end)
end

--- Asks the server for the viewer URL and opens it in the browser, reporting failures. If the
--- paper of `buf` is another one, hands `buf` to the client previewing it, or calls `start_at`
--- with that paper's folder.
local function open_preview(client, buf, start_at)
  ask(client, buf, function(err, reply)
    if not err and type(reply) == "table" and reply.otherMain then
      local other = move(buf, reply.otherMain)
      if other then return open_preview(other, buf, start_at) end
      return start_at(vim.fs.dirname(reply.otherMain))
    end
    if err or type(reply) ~= "table" then
      vim.notify("ltxp: no preview yet: " .. (err and err.message or "the file has no \\documentclass, and no main file was found"), vim.log.levels.ERROR)
      return
    end
    mains[client.id] = reply.main
    -- buffers of this paper may sit with an earlier client of the same folder
    for _, b in ipairs(vim.api.nvim_list_bufs()) do
      if vim.api.nvim_buf_is_loaded(b) then rehome(b) end
    end
    local url = reply.url
    local open_err
    if vim.ui.open then
      local _, err = vim.ui.open(url)
      open_err = err
    else
      local cmd = vim.fn.has("mac") == 1 and "open" or "xdg-open"
      if vim.fn.executable(cmd) == 0 or vim.fn.jobstart({ cmd, url }, { detach = true }) <= 0 then
        open_err = "cannot run " .. cmd
      end
    end
    if open_err then
      vim.notify(("ltxp: cannot open a browser (%s); open %s yourself"):format(open_err, url), vim.log.levels.WARN)
    else
      vim.notify("ltxp: preview at " .. url)
    end
  end)
end

local function track_cursor(buf)
  local timer = assert((vim.uv or vim.loop).new_timer())
  vim.api.nvim_create_autocmd({ "CursorMoved", "CursorMovedI" }, {
    group = vim.api.nvim_create_augroup("ltxp_cursor_" .. buf, {}),
    buffer = buf,
    callback = function()
      timer:stop()
      timer:start(M.opts.cursor_delay_ms or 100, 0, vim.schedule_wrap(function() notify_cursor(buf) end))
    end,
  })
end

--- The running client whose folder holds the file `name` most closely.
local function owner(name)
  local best, len = nil, 0
  for id, scope in pairs(scopes) do
    local closer = #scope > len or (#scope == len and best and id < best)
    if closer and vim.startswith(name, scope .. "/") and vim.lsp.get_client_by_id(id) then
      best, len = id, #scope
    end
  end
  return best
end

--- Attaches the TeX buffer `b` to the client that owns it, if it has none yet.
local function attach(b)
  if not TEX_FT[vim.bo[b].filetype] or client_for(b) then return end
  local id = owner(vim.api.nvim_buf_get_name(b))
  if id then
    vim.lsp.buf_attach_client(b, id)
    rehome(b)
  end
end

--- Starts a client for `buf` whose folder is `scope`, and hands it the buffers there. With
--- `own`, a new one even if one already runs there.
local function start(buf, scope, own)
  local cmd = M.opts.cmd or { "ltxp" }
  if vim.fn.executable(cmd[1]) == 0 then
    vim.notify(("ltxp: %s not found; install ltxp or set cmd in setup()"):format(cmd[1]), vim.log.levels.ERROR)
    return
  end
  local previous = client_for(buf)
  if previous then vim.lsp.buf_detach_client(buf, previous.id) end
  -- also runs when a buffer is moved back, which must not open the preview again
  local opened = false
  local id = vim.lsp.start({
    name = "ltxp",
    cmd = cmd,
    root_dir = scope,
    init_options = { openBrowser = false },
    on_attach = function(client, b)
      track_cursor(b)
      if b == buf and not opened then
        opened = true
        -- a client started for this very paper has no other to switch to
        open_preview(client, b, function(dir)
          if not own then start(b, dir, true) end
        end)
        notify_cursor(b)
      end
    end,
    on_exit = function(code, _, client_id)
      scopes[client_id], mains[client_id] = nil, nil
      if code ~= 0 then
        vim.schedule(function() vim.notify(("ltxp exited with code %d; see :LspLog"):format(code), vim.log.levels.ERROR) end)
      end
    end,
  }, { bufnr = buf, reuse_client = own and function() return false end or nil })
  if not id then return end
  scopes[id] = scope
  -- The preview follows the whole project: attach other TeX buffers under the same folder, and
  -- take over those that a client with a wider folder had.
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if b ~= buf and vim.api.nvim_buf_is_loaded(b) then
      local old = client_for(b)
      if old and old.id ~= id and #scope > #(scopes[old.id] or "") and vim.startswith(vim.api.nvim_buf_get_name(b), scope .. "/") then
        vim.lsp.buf_detach_client(b, old.id)
      end
      attach(b)
    end
  end
  vim.api.nvim_create_autocmd("FileType", {
    group = vim.api.nvim_create_augroup("ltxp_attach", {}),
    pattern = vim.tbl_keys(TEX_FT),
    callback = function(a) attach(a.buf) end,
  })
end

--- Opens the preview of the paper `buf` belongs to, starting ltxp for it if needed.
function M.preview(buf)
  buf = buf or vim.api.nvim_get_current_buf()
  if not TEX_FT[vim.bo[buf].filetype] then
    vim.notify("ltxp: :LtxpPreview needs a TeX buffer", vim.log.levels.ERROR)
    return
  end
  attach(buf)
  local running = client_for(buf)
  if running then
    open_preview(running, buf, function(dir) start(buf, dir, true) end)
    return notify_cursor(buf)
  end
  local dir = vim.fs.dirname(vim.api.nvim_buf_get_name(buf))
  local marker = vim.fs.find({ ".git", ".latexmkrc" }, { path = dir, upward = true })[1]
  start(buf, marker and vim.fs.dirname(marker) or dir)
end

--- Opens the LaTeX log of the latest finished compile in a split.
function M.log()
  local client = client_for(vim.api.nvim_get_current_buf()) or get_clients({ name = "ltxp" })[1]
  if not client then
    vim.notify("ltxp: not running; run :LtxpPreview first", vim.log.levels.ERROR)
    return
  end
  call(client, "request", "workspace/executeCommand", { command = "ltxp.logPath", arguments = {} }, function(err, path)
    if err or type(path) ~= "string" then
      vim.notify("ltxp: no log yet: no compile has finished", vim.log.levels.WARN)
      return
    end
    vim.cmd("split " .. vim.fn.fnameescape(path))
    vim.bo.readonly = true
    vim.cmd("normal! G")
  end)
end

--- `arg`: "on", "off", or "" to toggle whether the preview follows the cursor.
function M.set_sync(arg)
  if arg == "on" then M.sync = true elseif arg == "off" then M.sync = false else M.sync = not M.sync end
  vim.notify("ltxp: preview follows cursor: " .. (M.sync and "on" or "off"))
end

function M.stop()
  for _, c in ipairs(get_clients({ name = "ltxp" })) do call(c, "stop") end
  pcall(vim.api.nvim_del_augroup_by_name, "ltxp_attach")
end

function M.setup(opts)
  M.opts = opts or {}
  M.configured = true
  vim.api.nvim_create_user_command("LtxpPreview", function() M.preview() end, { desc = "Start ltxp and open the LaTeX preview" })
  vim.api.nvim_create_user_command("LtxpStop", M.stop, { desc = "Stop the ltxp LaTeX preview" })
  vim.api.nvim_create_user_command("LtxpLog", M.log, { desc = "Open the latest LaTeX log" })
  vim.api.nvim_create_user_command("LtxpSync", function(a) M.set_sync(a.args) end, {
    nargs = "?",
    complete = function() return { "on", "off" } end,
    desc = "Toggle the preview following the cursor",
  })
end

return M
