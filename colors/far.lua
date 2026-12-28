-- Far Manager's editor: light cyan on blue, a Colorer-like syntax palette.
vim.cmd('highlight clear')
if vim.fn.exists('syntax_on') == 1 then
  vim.cmd('syntax reset')
end
vim.g.colors_name = 'far'

local blue, cyan, red, black = '#000080', '#008080', '#800000', '#000000'
local lcyan, yellow, white = '#00ffff', '#ffff00', '#ffffff'
local lgrey, dgrey = '#c0c0c0', '#808080'
local lgreen, pale, lmagenta, lred = '#00ff00', '#80ffff', '#ff80ff', '#ff8080'

local function hi(groups, spec)
  for name in groups:gmatch('%S+') do
    vim.api.nvim_set_hl(0, name, spec)
  end
end

hi('Normal NormalNC', { fg = lcyan, bg = blue })
hi('NormalFloat', { fg = white, bg = cyan })
hi('FloatBorder FloatTitle', { fg = white, bg = cyan })
hi('WinBar StatusLine', { fg = black, bg = cyan })
hi('WinBarNC StatusLineNC TabLine', { fg = black, bg = lgrey })
hi('TabLineSel', { fg = black, bg = cyan })
hi('TabLineFill', { bg = cyan })
hi('Visual VisualNOS', { fg = black, bg = cyan })
hi('Cursor lCursor TermCursor', { fg = blue, bg = lcyan })
hi('CursorLine CursorColumn ColorColumn', { bg = '#0000a0' })
hi('LineNr SignColumn FoldColumn', { fg = dgrey, bg = blue })
hi('CursorLineNr', { fg = yellow, bg = blue, bold = true })
hi('Folded', { fg = lgrey, bg = '#0000a0' })
hi('VertSplit WinSeparator', { fg = lcyan, bg = blue })
hi('NonText EndOfBuffer Whitespace SpecialKey Conceal', { fg = '#4060c0' })
hi('Pmenu', { fg = white, bg = cyan })
hi('PmenuSel', { fg = white, bg = black })
hi('PmenuSbar', { bg = cyan })
hi('PmenuThumb', { bg = lgrey })
hi('WildMenu', { fg = white, bg = black })
hi('Search', { fg = black, bg = lgrey })
hi('IncSearch CurSearch Substitute', { fg = black, bg = yellow })
hi('MatchParen', { fg = yellow, bg = cyan, bold = true })
hi('ErrorMsg Error', { fg = white, bg = red })
hi('WarningMsg', { fg = yellow })
hi('MoreMsg Question', { fg = lgreen })
hi('ModeMsg MsgArea', { fg = lcyan })
hi('MsgSeparator', { fg = black, bg = cyan })
hi('Title', { fg = yellow, bold = true })
hi('Directory', { fg = white })
hi('QuickFixLine', { fg = black, bg = cyan })

hi('Comment', { fg = dgrey })
hi('Constant Number Boolean Float', { fg = pale })
hi('String Character', { fg = lgreen })
hi('Identifier @variable', { fg = lcyan })
hi('Function', { fg = yellow })
hi('Statement Conditional Repeat Label Keyword Exception', { fg = white, bold = true })
hi('Operator Delimiter', { fg = white })
hi('PreProc Include Define Macro PreCondit', { fg = lmagenta })
hi('Type StorageClass Structure Typedef', { fg = '#00ff80' })
hi('Special SpecialChar Tag SpecialComment Debug', { fg = lred })
hi('Underlined', { fg = white, underline = true })
hi('Todo', { fg = black, bg = yellow })

hi('DiffAdd', { fg = white, bg = '#006000' })
hi('DiffChange', { fg = white, bg = cyan })
hi('DiffText', { fg = black, bg = yellow })
hi('DiffDelete', { fg = lgrey, bg = red })
hi('Added diffAdded', { fg = lgreen })
hi('Changed diffChanged', { fg = yellow })
hi('Removed diffRemoved', { fg = lred })

hi('DiagnosticError', { fg = lred })
hi('DiagnosticWarn', { fg = yellow })
hi('DiagnosticInfo', { fg = white })
hi('DiagnosticHint', { fg = lgrey })
hi('DiagnosticOk', { fg = lgreen })
hi('SpellBad', { undercurl = true, sp = lred })
hi('SpellCap SpellRare SpellLocal', { undercurl = true, sp = yellow })
