if vim.g.loaded_nfar then
  return
end
vim.g.loaded_nfar = 1

vim.api.nvim_create_user_command('Nfar', function(command)
  require('nfar').open(command.args)
end, { nargs = '?', complete = 'dir', desc = 'Pick files in nfar' })
