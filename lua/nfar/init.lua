-- nfar for Neovim: Far's keys and colours, and the panels as a file picker.
-- The nfar app carries these same files for the editor it embeds.
local M = {}

M.options = {
  program = 'nfar', -- the app, for :Nfar
  keys = false, -- F2 save, F7 search, F10 quit
  colors = false, -- the `far` colour scheme
  windows = false, -- Ctrl+H, J, K and L go to another window
  complete = false, -- suggest words while typing
}

function M.setup(options)
  M.options = vim.tbl_extend('force', M.options, options or {})
  if M.options.keys then
    require('nfar.keys').map()
  end
  if M.options.windows then
    require('nfar.windows').map()
  end
  if M.options.complete then
    require('nfar.complete').start()
  end
  if M.options.colors then
    vim.cmd.colorscheme('far')
  end
end

-- Show the panels in a tab of their own. Files picked there open in the window
-- this was called from.
function M.open(dir)
  if vim.env.NFAR_RUNTIME then
    return vim.notify('nfar: already inside nfar, F10 goes back to the panels', vim.log.levels.WARN)
  end
  local program = vim.fn.exepath(M.options.program)
  if program == '' then
    return vim.notify('nfar: cannot find ' .. M.options.program, vim.log.levels.ERROR)
  end
  if not dir or dir == '' then
    dir = vim.bo.buftype == '' and vim.fn.expand('%:p:h') or ''
  end
  dir = vim.fn.fnamemodify(vim.fn.expand(dir), ':p')
  if vim.fn.isdirectory(dir) == 0 then
    dir = vim.fn.getcwd()
  end

  local origin = vim.api.nvim_get_current_win()
  local chosen = vim.fn.tempname()
  vim.cmd('tabnew')
  local buf = vim.api.nvim_get_current_buf()
  vim.bo[buf].bufhidden = 'wipe'
  vim.wo.number, vim.wo.relativenumber, vim.wo.signcolumn = false, false, 'no'

  local function finish()
    if vim.api.nvim_buf_is_valid(buf) then
      vim.api.nvim_buf_delete(buf, { force = true })
    end
    if vim.api.nvim_win_is_valid(origin) then
      vim.api.nvim_set_current_win(origin)
    end
    local file = io.open(chosen, 'rb')
    if not file then
      return
    end
    local names = file:read('*a')
    file:close()
    os.remove(chosen)
    for name in names:gmatch('%Z+') do
      -- As an argument, not as text: a name can hold line breaks.
      local ok, err = pcall(vim.api.nvim_cmd, {
        cmd = 'edit',
        args = { name },
        magic = { file = false, bar = false },
        mods = { confirm = true },
      }, {})
      if not ok then
        return vim.notify('nfar: ' .. tostring(err), vim.log.levels.ERROR)
      end
    end
  end

  local job = { on_exit = vim.schedule_wrap(finish) }
  local command = { program, '--choose', chosen, '--', dir, dir }
  if vim.fn.has('nvim-0.11') == 1 then
    job.term = true
    vim.fn.jobstart(command, job)
  else
    vim.fn.termopen(command, job)
  end
  vim.cmd('startinsert')
end

return M
