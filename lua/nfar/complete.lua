-- Suggestions while typing, from the words in the open files, with what comes
-- with Neovim. Nothing is put in the text unless it is chosen from the list.
local M = {}

-- Looking through more than this on every key would be felt.
local MOST_BYTES = 5 * 1024 * 1024

local typed = false

local function suggest()
  local line, col = vim.api.nvim_get_current_line(), vim.fn.col('.') - 1
  local size = vim.api.nvim_buf_get_offset(0, vim.api.nvim_buf_line_count(0))
  if
    vim.fn.pumvisible() == 1
    or vim.bo.buftype ~= ''
    -- Saved since: looking for words would mark it as changed again.
    or not vim.bo.modified
    or size > MOST_BYTES
    or vim.fn.reg_executing() ~= ''
    or vim.fn.match(line:sub(1, col), '\\k$') == -1
  then
    return
  end
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes('<C-n>', true, false, true), 'n', false)
end

-- Newer versions of Neovim map Tab themselves, for snippets.
local function free(lhs)
  local map = vim.fn.maparg(lhs, 'i', false, true)
  return next(map) == nil or (map.desc or ''):match('^vim%.snippet') ~= nil
end

local function when_open(key, otherwise)
  vim.keymap.set('i', otherwise, function()
    return vim.fn.pumvisible() == 1 and key or otherwise
  end, { expr = true })
end

function M.start()
  vim.o.completeopt = 'menuone,noselect'
  vim.o.complete = '.,w,b'
  vim.o.pumheight = 10
  -- No "match 1 of 5" or "scanning" at the bottom.
  vim.opt.shortmess:append('cC')

  local group = vim.api.nvim_create_augroup('nfar_complete', {})
  vim.api.nvim_create_autocmd('InsertCharPre', {
    group = group,
    callback = function()
      typed = true
    end,
  })
  -- Only what was typed: not after a paste, an undo or a deletion.
  vim.api.nvim_create_autocmd('TextChangedI', {
    group = group,
    callback = function()
      if typed then
        typed = false
        suggest()
      end
    end,
  })
  vim.api.nvim_create_autocmd('InsertEnter', {
    group = group,
    callback = function()
      typed = false
    end,
  })

  for lhs, key in pairs({ ['<Tab>'] = '<C-n>', ['<S-Tab>'] = '<C-p>' }) do
    if free(lhs) then
      when_open(key, lhs)
    end
  end
  -- Takes what was chosen. With nothing chosen the list must not swallow it.
  if free('<CR>') then
    vim.keymap.set('i', '<CR>', function()
      if vim.fn.pumvisible() == 0 then
        return '<CR>'
      end
      return vim.fn.complete_info({ 'selected' }).selected == -1 and '<C-e><CR>' or '<C-y>'
    end, { expr = true })
  end
end

return M
