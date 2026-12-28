-- Run by `Nvim::open`. The work is done from the main loop, not in the request,
-- so that a swap file or another question is put to the user as usual.
local name, line, column = ...
local api = vim.api
local escapes = 0

local function floating(win)
  return api.nvim_win_get_config(win).relative ~= ''
end

-- Whether a file belongs in this window: not in a list, a tool's panel or a popup.
local function takes(win)
  if floating(win) or (vim.fn.exists('+winfixbuf') == 1 and vim.wo[win].winfixbuf) then
    return false
  end
  local kind = vim.bo[api.nvim_win_get_buf(win)].buftype
  return kind == '' or kind == 'help' or kind == 'acwrite'
end

local function go_to_window(buf)
  local shown = vim.fn.bufwinid(buf)
  if shown ~= -1 then
    return api.nvim_set_current_win(shown)
  end
  local wins = { api.nvim_get_current_win(), vim.fn.win_getid(vim.fn.winnr('#')) }
  vim.list_extend(wins, api.nvim_tabpage_list_wins(0))
  for _, win in ipairs(wins) do
    if win ~= 0 and takes(win) then
      return api.nvim_set_current_win(win)
    end
  end
  -- None will have it, so make one that will. A popup cannot be split.
  for _, win in ipairs(api.nvim_tabpage_list_wins(0)) do
    if not floating(win) then
      api.nvim_set_current_win(win)
      break
    end
  end
  vim.cmd('topleft new')
  vim.bo.bufhidden = 'wipe'
  if vim.fn.exists('+winfixbuf') == 1 then
    vim.wo.winfixbuf = false
  end
end

local open

local function try()
  local ok, err = pcall(open)
  if not ok then
    api.nvim_echo({ { 'nfar: ' .. tostring(err), 'ErrorMsg' } }, true, {})
  end
end

function open()
  local mode = api.nvim_get_mode().mode
  -- A question on screen is the user's to answer.
  if vim.v.vim_did_enter == 0 or mode == 'r?' then
    return vim.defer_fn(try, 20)
  end
  local cmdwin = vim.fn.getcmdwintype() ~= ''
  if (cmdwin or (mode ~= 'n' and mode ~= 'nt')) and escapes < 50 then
    escapes = escapes + 1
    if cmdwin and mode == 'n' then
      vim.cmd('quit')
    else
      local keys = api.nvim_replace_termcodes('<C-\\><C-n>', true, false, true)
      api.nvim_feedkeys(keys, 'n', false)
    end
    return vim.defer_fn(try, 10)
  end

  -- Takes the name as it is: nothing in it is expanded or run.
  local buf = vim.fn.bufadd(name)
  go_to_window(buf)
  vim.bo[buf].buflisted = true
  if api.nvim_get_current_buf() ~= buf then
    vim.cmd('hide buffer ' .. buf)
  end
  if api.nvim_get_current_buf() ~= buf then
    return
  end
  if line == -1 then
    vim.cmd('normal! G^')
  elseif line > 0 then
    vim.fn.cursor(line, column)
    vim.cmd('normal! zvzz')
  end
end

vim.schedule(try)
