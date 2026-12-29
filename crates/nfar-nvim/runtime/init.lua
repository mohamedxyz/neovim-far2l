-- nfar's bundled config: stock Neovim with our own plugin. It stays modal.
local dir = vim.env.NFAR_RUNTIME
vim.opt.runtimepath:prepend(dir)

local o = vim.o
o.termguicolors = true
o.background = 'dark'
vim.cmd('filetype plugin indent on')
vim.cmd('syntax enable')
require('nfar').setup({ keys = true, colors = true, windows = true, complete = true })

-- One Far-like status line, at the top.
o.laststatus = 0
o.winbar = " %<%F %{&modified?'*':''}%=%{&fileencoding!=''?&fileencoding:&encoding}"
  .. '  Line %l/%L  Col %v '
o.ruler = false
o.number = false
o.relativenumber = false
o.shortmess = o.shortmess .. 'I'

o.mouse = 'a'
o.undofile = false
o.swapfile = true
o.expandtab = true
o.tabstop = 4
o.shiftwidth = 4
o.softtabstop = 4
o.autoindent = true
o.ignorecase = true
o.smartcase = true
if vim.fn.has('clipboard') == 1 then
  o.clipboard = 'unnamedplus'
end

-- Built in from 0.11.
if vim.fn.has('nvim-0.11') == 0 then
  for lhs, command in pairs({ [']q'] = 'cnext', ['[q'] = 'cprevious' }) do
    if vim.fn.maparg(lhs, 'n') == '' then
      vim.keymap.set('n', lhs, ':<C-U>execute v:count1 . "' .. command .. '"<CR>')
    end
  end
end
