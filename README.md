# nfar

Two blue panels, a row of F-keys, real Neovim behind `F4`, and a screen for checking
what your coding agent did.

![The review screen: changed files on the left, added and removed lines on the right](docs/images/review.png)

nfar is a file manager for Linux, Windows and macOS in the style of
[far2l](https://github.com/elfmz/far2l), written in Rust. The editor and viewer
are your own unmodified `nvim`, drawn inside the app.

```
╔═════════════ /home/me ═══════════════╗╔═════════════ /home/me ══════════18:27
║n      Name       │       Name        ║║n      Name       │       Name        ║
║..                │main.rs            ║║..                │main.rs            ║
║docs              │                   ║║docs              │                   ║
╚══════ 290 938 bytes in 5 files ══════╝╚══════ 290 938 bytes in 5 files ══════╝
~$
1Help   2UserMn 3View   4Edit   5Copy   6RenMov 7MkFold 8Delete 9ConfMn 10Quit
```

## Install

Needs Neovim 0.9.5 or newer. On Linux and Apple silicon Macs, once there is a release:

```sh
curl -fsSL https://raw.githubusercontent.com/mohamedxyz/neovim-far2l/HEAD/scripts/install.sh | sh
```

It puts `nfar` in `~/.local/bin`. Windows builds, and all the others, are on the
[releases page](https://github.com/mohamedxyz/neovim-far2l/releases). Files for
Homebrew, Scoop and the AUR come with each release, in `package-managers.tar.gz`.

Or build it yourself. The same command works on Linux, macOS and Windows, with
[Rust](https://rustup.rs) 1.91 or newer:

```sh
cargo install --locked --git https://github.com/mohamedxyz/neovim-far2l nfar
nfar [LEFT_DIR [RIGHT_DIR]]
```

Rust needs the system's linker: `build-essential` or `gcc` on Linux,
`xcode-select --install` on macOS, and Visual Studio's C++ build tools on Windows,
which the Rust installer offers to add. In a copy of this repository, use
`cargo install --locked --path crates/nfar`.

## Stay where you were

To have your shell follow nfar when you quit, start it as `nf`. Add this to your
shell's startup file:

```sh
eval "$(nfar --init bash)"        # ~/.bashrc, or zsh in ~/.zshrc
nfar --init fish | source         # ~/.config/fish/config.fish
Invoke-Expression (nfar --init powershell | Out-String)   # $PROFILE
```

## Which Neovim config?

| Option | You get |
|---|---|
| nothing, or `--nvim-config bundled` | Far-style colours and keys. Your own config is ignored. |
| `--nvim-config user` | Your normal Neovim, plugins and theme included |
| `--nvim-config path/to/init.lua` | That file |

The bundled config is still modal Neovim: `i` to type, `Esc` to stop. `F2` saves,
`F7` searches, `F10` quits. Add `--far-keys` to get those keys with your own config.

`Ctrl+H` `Ctrl+J` `Ctrl+K` `Ctrl+L` go to the window on that side; `:vs` and `:sp` split
one. Words from the open files are suggested as you type: `Tab` and `Shift+Tab` choose
and `Enter` takes it; anything else goes on typing. There is no language server in it. If you have one in
your own config, use that: `--nvim-config user`, or `config = "user"` in the
[settings](#settings) to keep it.

## As a Neovim plugin

The Neovim part is an ordinary plugin, so it also works the other way round: nfar
inside your own Neovim. `:Nfar [dir]` shows the panels, and `F4` or `Enter` opens the
file, or all selected files with `F4`, in the window you came from. With lazy.nvim:

```lua
{
  'mohamedxyz/neovim-far2l',
  opts = {},           -- keys, colors, windows, complete = true for the bundled extras
  main = 'nfar',
}
```

It needs the `nfar` program on your `PATH`, or `program = '/path/to/nfar'` in `opts`.
Other programs can use the same picker with `nfar --choose FILE`.

## Keys

| Files | |
|---|---|
| `Enter` | Open a folder or archive, run a program or script, open the rest in its usual app. `F4` edits |
| `F3` `F4` `Shift+F4` | View, edit, edit a new file |
| `F12` | From the editor to the panels and back. The files stay open |
| `F5` `F6` `F7` | Copy, rename or move, make a folder |
| `F8` / `Shift+F8` | Move to the trash / delete for good |
| `Shift+F6` | Edit the names of the selected files, or all, as text |
| `Ctrl+Z` | Take back the last move or rename |
| `Ctrl+Q` | Quick view: the file under the cursor in the other panel |
| `Ctrl+B` | Bring back a copy, move or delete running in the background |
| `Shift+Enter` | Open anything in its usual app, scripts too |

| Getting around | |
|---|---|
| Arrows, or `Ctrl+H` `Ctrl+J` `Ctrl+K` `Ctrl+L` | Move left, down, up, right. In lists too, up and down |
| `Ctrl+P` | Find a file by a few letters of its path. Skips what `.gitignore` names |
| `Alt+F7` or `Ctrl+F` | Search in files. `Enter` opens the line, `:cnext` goes on to the next |
| `Alt+F12` or `Ctrl+G` | Bookmarks and the folders you use most |
| `Ctrl+D` | Bookmark this folder, or forget the bookmark |
| `Alt+S` | Connect to another machine by SSH |
| `Tab`, `Ins` | Other panel, select |
| `+` `-` `*` | Select, unselect by mask; invert (empty command line only) |
| `Alt+F1` `Alt+F2` | Change drive, left or right panel |

| Git | |
|---|---|
| `Alt+G` | [Review](#checking-what-an-agent-did) everything that has changed |
| `Alt+D` | Compare the file under the cursor with the last commit |

| The rest | |
|---|---|
| `F2` `F9` `F10` | Your commands, menu, quit |
| `Ctrl+O` | Panels off: a full shell. `Shift+PgUp` or the wheel scrolls it |
| `Shift+F2` | The shell's output in Neovim, to search and copy |
| `Ctrl+E` `Ctrl+X` | Command history |
| `Ctrl+U` `Ctrl+R` `Alt+H` | Swap panels, reread, hidden files |
| `Ctrl+1` `Ctrl+2` `Ctrl+3` | Brief, medium, full view |
| `Ctrl+F3` … `Ctrl+F7` | Sort by name, extension, date, size, not at all |

Some terminals keep `F1`, `F10` or `F11` for themselves, and many can't send
`Ctrl+1`, `Ctrl+F3` or `Shift+Enter`. Everything except the shell is also in the `F9` menu.

Type a command and press Enter to run it in the panel's folder. The panels come
back when it finishes; `Ctrl+O` shows the output. If you `cd` in the shell, the panel
goes there too. Commands run in your `$SHELL`, or in PowerShell on Windows. A command
that starts with a space stays out of the history.

## Checking what an agent did

`Alt+G`, or `nfar --review` from the shell, shows every changed file with its lines
beside it. On a branch with commits of its own that is everything since the branch
started, committed or not; otherwise it is what differs from the last commit. The
screen keeps up while the agent works.

A note on a line, ready to hand back to the agent with `F5`:

![A note under a changed line that says: This hides every error and can charge twice](docs/images/note.png)

| In the review | |
|---|---|
| `Enter`, `Tab` | Read the file's lines, and back to the list. `Enter` in the lines shows old and new side by side in Neovim |
| `Space` | Reviewed: on to the next file. The mark goes away if the file changes again |
| `F8` | In the list, reject the whole file; in the lines, only the change under the cursor |
| `U` | Take back a rejection, until you quit nfar |
| `N` | Write a note about the line or the file. An empty one goes away |
| `F5` | Copy all notes, or save them as Markdown, to give to the agent |
| `F2` | Stage the files marked as reviewed |
| `F3` `F4` | View or edit the file, at the same line |
| `F6` | Compare with the last commit, the start of the branch, or an older commit |
| `F7` | Go to another worktree, with what has been done in each |
| `Alt+Down` `Alt+Up`, or `]` `[` | Next change, last change |
| `P` `Ctrl+O` `Esc` | Show the file in the panel, the shell, back |

Rejecting puts the file back as it was, also in Git's index; a new file goes to the
trash. nfar refuses if the file has changed since you looked at it. Marks and notes are
kept next to nfar's other state, not in your repository. nfar runs no agent itself, and
works with any of them.

Copying uses your terminal's clipboard support, plus `wl-copy`, `xclip` or `pbcopy` if
you have it. If nothing arrives, save the notes as a file.

## Git

In a Git repository the panels mark what has changed: `*` modified, `+` staged as new,
`?` not known to Git, `!` conflict. The bottom line has the branch, how far it is
ahead or behind, and a `*` if anything has changed. Needs Git 2.26 or newer.

## Archives and other machines

`Enter` opens zip and tar files, also packed with gzip, bzip2, xz or zstd. They can be
read and copied from, not changed.

`Alt+S` takes what you would give to `ssh`: `host`, `user@host`, or a name from your
`~/.ssh/config`. nfar runs your own `ssh`, so your keys and settings apply. It can't
ask for passwords: use a key or an agent, and accept a new machine's key once by
running `ssh host` in the shell. Files edited there are sent back when you close the
editor; if one has changed there in the meantime, nfar asks first. There is no trash
and no undo on another machine, and `F8` there deletes for good.

## Settings

`~/.config/nfar/config.toml`, or `%APPDATA%\nfar\config.toml` on Windows, all
optional:

```toml
show_hidden = true
opener = "feh"       # for files that aren't text; default: the desktop's choice

[nvim]
config = "user"      # bundled, user, or a path
program = "nvim"
far_keys = true

# Your own keys, on top of the usual ones. "none" frees a key.
[keys]
"ctrl-n" = "make_folder"
"f11" = "toggle_panels"

# The F2 menu. {name} {files} {dir} {other} become quoted paths.
[[menu]]
title = "Pack selected files"
command = "tar czf files.tar.gz -- {files}"
```

A project can bring its own `F2` commands in a file called `.nfar.toml` at its top,
with the same `[[menu]]` entries; `{root}` is the folder that file is in. nfar shows
you the commands and asks before it uses them, and asks again when the file changes.

Folders, bookmarks, sorting and command history are remembered in
`~/.local/state/nfar/state.json`, or `%LOCALAPPDATA%\nfar\state.json` on Windows.
Reviews are in the folder `reviews` beside it.

Commands for `[keys]`: `help` `user_menu` `view` `edit` `edit_new` `open` `copy`
`move` `make_folder` `delete` `wipe` `menu` `quit` `switch_panel` `swap_panels`
`toggle_panels` `toggle_left` `toggle_right` `shell_output` `jobs` `reread`
`toggle_hidden` `view_brief` `view_medium` `view_full` `sort_name` `sort_extension`
`sort_modified` `sort_size` `unsorted` `select` `unselect` `invert_selection`
`drive_left` `drive_right` `go_root` `go_home` `sync_other` `find_file` `search_text`
`folders` `bookmark` `changes` `diff` `bulk_rename` `switch_editor` `quick_view` `undo`
`connect`

## The font

A terminal app can't choose the terminal's font. For the full DOS look, install
**IBM VGA 8x16** from the [Oldschool PC Font Pack](https://int10h.org/oldschool-pc-fonts/)
and pick it in your terminal's settings. Truecolor gives the exact Far shades;
otherwise the nearest available colours are used.

## Not there yet

Changing archives, a hex viewer, and a window mode with the font built in.
See [PLAN.md](PLAN.md). far2l plugins are not supported and aren't planned.

## Licence

MIT. nfar is an independent project and contains no far2l code.
