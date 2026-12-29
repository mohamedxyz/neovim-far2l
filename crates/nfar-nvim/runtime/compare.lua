-- The file in the current window beside an older version of it, which is on the
-- left and cannot be edited. Run at startup.
local api = vim.api
local path = vim.env.NFAR_COMPARE
vim.env.NFAR_COMPARE = nil
local asked = tonumber(vim.env.NFAR_COMPARE_LINE)
vim.env.NFAR_COMPARE_LINE = nil

local file_win = api.nvim_get_current_win()
local file = api.nvim_get_current_buf()
local older = vim.fn.bufadd(path)
vim.bo[older].swapfile = false
vim.fn.bufload(older)
vim.cmd('leftabove vertical sbuffer ' .. older)
vim.bo[older].buftype = 'nowrite'
vim.bo[older].bufhidden = 'wipe'
vim.bo[older].buflisted = false
vim.bo[older].readonly = true
vim.bo[older].modifiable = false
if vim.bo[older].filetype == '' then
  vim.bo[older].filetype = vim.bo[file].filetype
end
vim.cmd('diffthis')
api.nvim_set_current_win(file_win)
vim.cmd('diffthis')

-- At the line asked for, or the first difference, which may well be the first line.
vim.cmd('diffupdate')
api.nvim_win_set_cursor(0, { math.min(asked or 1, api.nvim_buf_line_count(file)), 0 })
if not asked and vim.fn.diff_hlID(1, 1) == 0 and vim.fn.diff_filler(1) == 0 then
  vim.cmd('silent! normal! ]c')
end

-- The older version is only there beside the file: it never stays behind alone.
local function windows()
  local beside, others = {}, {}
  for _, win in ipairs(api.nvim_list_wins()) do
    if api.nvim_win_get_config(win).relative == '' then
      table.insert(api.nvim_win_get_buf(win) == older and beside or others, win)
    end
  end
  return beside, others
end

local group = api.nvim_create_augroup('nfar_compare', {})

-- `:q` in the file's window: close the other first, so that this one ends it all.
-- With unsaved changes leave it to `WinClosed`, which asks about them.
api.nvim_create_autocmd('QuitPre', {
  group = group,
  callback = function()
    local beside, others = windows()
    if #others == 1 and others[1] == api.nvim_get_current_win() and not vim.bo.modified then
      for _, win in ipairs(beside) do
        api.nvim_win_close(win, true)
      end
    end
  end,
})

api.nvim_create_autocmd('WinClosed', {
  group = group,
  callback = vim.schedule_wrap(function()
    local beside, others = windows()
    if #beside == 0 or (api.nvim_buf_is_valid(file) and #vim.fn.win_findbuf(file) > 0) then
      return
    end
    if #others > 0 then
      for _, win in ipairs(beside) do
        api.nvim_win_close(win, true)
      end
    elseif not pcall(vim.cmd, 'confirm qall') and api.nvim_buf_is_valid(file) then
      -- Staying after all: with the file, not with its old version.
      vim.cmd('buffer ' .. file)
      vim.cmd('diffoff')
    end
  end),
})

api.nvim_create_autocmd('BufWipeout', {
  group = group,
  buffer = older,
  callback = vim.schedule_wrap(function()
    for _, win in ipairs(vim.fn.win_findbuf(file)) do
      api.nvim_win_call(win, function()
        vim.cmd('diffoff')
      end)
    end
  end),
})
