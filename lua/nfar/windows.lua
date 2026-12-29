-- Ctrl with h, j, k or l goes to the window on that side.
local M = {}

function M.map()
  for _, side in ipairs({ 'h', 'j', 'k', 'l' }) do
    vim.keymap.set({ 'n', 'x' }, '<C-' .. side .. '>', function()
      local before = vim.api.nvim_get_current_win()
      vim.cmd(vim.v.count1 .. 'wincmd ' .. side)
      -- With nowhere to go, Ctrl+L still does what it does in Neovim.
      if side == 'l' and vim.api.nvim_get_current_win() == before then
        vim.cmd('nohlsearch | diffupdate | redraw!')
      end
    end, { desc = 'Go to another window' })
  end
end

return M
