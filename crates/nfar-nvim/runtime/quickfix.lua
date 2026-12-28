-- Run by `Nvim::set_quickfix`.
local title, items, current = ...

local function set()
  local list = {}
  for i, item in ipairs(items) do
    list[i] = { filename = item[1], lnum = item[2], col = item[3], text = item[4] }
  end
  -- Each new name makes a buffer, which plugins need not hear about.
  local ignored = vim.o.eventignore
  vim.o.eventignore = 'all'
  local what = { title = title, items = list, idx = #list > 0 and current or nil }
  local ok, err = pcall(vim.fn.setqflist, {}, ' ', what)
  vim.o.eventignore = ignored
  assert(ok, err)
end

-- Startup may still be going on just after the editor was started.
if vim.v.vim_did_enter == 1 then
  set()
else
  vim.api.nvim_create_autocmd('VimEnter', { once = true, callback = set })
end
