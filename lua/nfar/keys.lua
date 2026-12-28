-- Far's editor keys. Never replaces a mapping that already exists.
local M = {}
local view = vim.env.NFAR_VIEW == '1'

local function report(err)
  vim.api.nvim_echo({ { tostring(err):gsub('^.-:%s*(E%d+:)', '%1'), 'ErrorMsg' } }, true, {})
end

local function run(cmd)
  local ok, err = pcall(vim.cmd, cmd)
  if not ok then
    report(err)
  end
  return ok
end

local function unnamed(buf)
  return vim.bo[buf].buftype == '' and vim.api.nvim_buf_get_name(buf) == ''
end

local function save_as()
  local name = vim.fn.input({ prompt = 'Save file as: ', completion = 'file', cancelreturn = '' })
  if name == '' then
    return false
  end
  -- Clear the prompts and stay silent, or "written" lands on a hit-enter prompt.
  vim.cmd('redraw')
  return run('silent confirm saveas ' .. vim.fn.fnameescape(vim.fn.fnamemodify(name, ':p')))
end

local function save()
  if view then
    return
  end
  if unnamed(0) then
    save_as()
  elseif vim.api.nvim_buf_get_name(0):find('%c') then
    -- A line break in the name splits the "written" message and makes nvim stop
    -- at a hit-enter prompt. Other names are not silenced: that would also hide
    -- the question about a file that changed on disk.
    if run('silent confirm write') then
      vim.api.nvim_echo({ { 'File saved' } }, false, {})
    end
  else
    run('confirm write')
  end
end

-- Ask about a changed buffer that has no name. False to stay.
local function settle(buf)
  if buf ~= vim.api.nvim_get_current_buf() then
    -- Show what the question is about. A window that will not take it is split.
    if not pcall(vim.cmd, 'hide buffer ' .. buf) and not run('sbuffer ' .. buf) then
      return false
    end
    vim.cmd('redraw')
  end
  local choice = vim.fn.confirm('Save changes to the new file?', '&Yes\n&No\n&Cancel', 1)
  if choice == 2 then
    vim.bo[buf].modified = false
    return true
  end
  return choice == 1 and save_as()
end

local function quit()
  -- `:confirm` would silently call an unnamed buffer "Untitled". The one on
  -- screen is asked about first.
  local bufs = vim.api.nvim_list_bufs()
  table.insert(bufs, 1, vim.api.nvim_get_current_buf())
  for _, buf in ipairs(bufs) do
    if vim.bo[buf].modified and unnamed(buf) and not settle(buf) then
      return
    end
  end
  local ok, err = pcall(vim.cmd, 'confirm qall')
  -- Cancelling the question surfaces as "no write since last change".
  if not ok and not tostring(err):match('E37:') and not tostring(err):match('E162:') then
    report(err)
  end
end

local function map(mode, lhs, rhs)
  if vim.fn.maparg(lhs, mode) == '' then
    vim.keymap.set(mode, lhs, rhs, { silent = type(rhs) == 'function' })
  end
end

function M.map()
  for _, mode in ipairs({ 'n', 'i', 'x' }) do
    local once = mode == 'i' and '<C-o>' or ''
    map(mode, '<F2>', save)
    map(mode, '<F7>', once .. '/')
    map(mode, '<S-F7>', once .. 'n')
    map(mode, '<F10>', quit)
    if view then
      map(mode, '<F3>', quit)
    end
  end

  -- Normal mode only, so Esc in insert mode stays instant. A user's own <Esc>
  -- mapping would be delayed by this one, so leave it alone then.
  if vim.fn.maparg('<Esc>', 'n') == '' then
    map('n', '<Esc><Esc>', quit)
  end
end

return M
