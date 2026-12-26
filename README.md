# nfar

Two blue panels, a row of F-keys, and real Neovim behind `F4`.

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

Needs Neovim 0.9.5 or newer. Ready-made builds for Linux, Windows and Apple
silicon Macs are on the [releases page](https://github.com/mohamedxyz/neovim-far2l/releases).

Or build it, with Rust 1.91 or newer:

```sh
cargo install --path crates/nfar
nfar [LEFT_DIR [RIGHT_DIR]]
```

## Which Neovim config?

| Option | You get |
|---|---|
| nothing, or `--nvim-config bundled` | Far-style colours and keys. Your own config is ignored. |
| `--nvim-config user` | Your normal Neovim, plugins and theme included |
| `--nvim-config path/to/init.lua` | That file |

The bundled config is still modal Neovim: `i` to type, `Esc` to stop. `F2` saves,
`F7` searches, `F10` quits. Add `--far-keys` to get those keys with your own config.

## Keys

| Key | Does |
|---|---|
| `F3` `F4` `Shift+F4` | View, edit, edit a new file |
| `F5` `F6` `F7` | Copy, rename or move, make a folder |
| `F8` / `Shift+F8` | Move to the trash / delete for good |
| `F9` `F10` | Menu, quit |
| `Tab`, `Ins` | Other panel, select |
| `Alt+F1` `Alt+F2` | Change drive, left or right panel |
| `+` `-` `*` | Select, unselect by mask; invert (empty command line only) |
| `Ctrl+O` | Panels off: a full shell |
| `Ctrl+U` `Ctrl+R` `Ctrl+H` | Swap panels, reread, hidden files |
| `Ctrl+1` `Ctrl+2` `Ctrl+3` | Brief, medium, full view |
| `Ctrl+F3` … `Ctrl+F7` | Sort by name, extension, date, size, not at all |

Some terminals keep `F1`, `F10` or `F11` for themselves, and many can't send
`Ctrl+1`. Everything except the shell is also in the `F9` menu.

Type a command and press Enter to run it in the panel's folder. The panels come
back when it finishes; `Ctrl+O` shows the output. It runs in your `$SHELL`, or in
PowerShell on Windows.

## Settings

`~/.config/nfar/config.toml`, or `%APPDATA%\nfar\config.toml` on Windows, all
optional:

```toml
show_hidden = true

[nvim]
config = "user"      # bundled, user, or a path
program = "nvim"
far_keys = true

# The F2 menu. {name} {files} {dir} {other} become quoted paths.
[[menu]]
title = "Pack selected files"
command = "tar czf files.tar.gz -- {files}"
```

## The font

A terminal app can't choose the terminal's font. For the full DOS look, install
**IBM VGA 8x16** from the [Oldschool PC Font Pack](https://int10h.org/oldschool-pc-fonts/)
and pick it in your terminal's settings. Truecolor gives the exact Far shades;
otherwise the nearest available colours are used.

## Not there yet

File search, archives, a hex viewer, and a window mode with the font built in.
See [PLAN.md](PLAN.md). far2l plugins are not supported and aren't planned.

## Licence

MIT. nfar is an independent project and contains no far2l code.
