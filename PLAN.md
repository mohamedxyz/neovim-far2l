# nfar: a far2l-style file manager in Rust, with real Neovim inside

Status: **v0.1 is built** (phases 0 to 2). Phases 3 and 4 are still ahead.
`nfar` is a working name for the binary.

## 1. What we're building

A two-panel file manager that looks and drives like far2l. `F3`, `F4` and
`Shift+F4` don't open a home-made editor: they open a stock `nvim`, drawn
inside the app's own frame.

- **Neovim is untouched.** No fork, no patches, no plugins to install. We start
  the user's `nvim` binary as a child process and draw what it sends us.
- **Config is injected by default.** Out of the box you get our Far-looking config.
- **Your own config if you ask.** `--nvim-config user` or a path to an `init.lua`.
- **The look is far2l's.** Same colours, double-line boxes, keybar and dialogs,
  plus an optional window mode with a DOS VGA font.

### Not in v1

far2l plugin compatibility, Windows, remote filesystems (NetRocks), macros,
the Colorer engine (Neovim already does syntax).

## 2. Decisions

| Topic | Decision | Why |
|---|---|---|
| UI toolkit | `ratatui` + `crossterm` | Cell-based like Far. Its `Backend` trait lets the window mode reuse every widget. |
| Neovim link | `nvim --embed`, msgpack-RPC over stdio, `ext_linegrid` | Official way to embed; gives us a cell grid to paste into the frame. |
| RPC client | Small one of our own on `rmpv`, with threads and channels | We need few calls. Avoids an async runtime. |
| Shell area (`Ctrl+O`) | `portable-pty` + `vt100` | Works the same in terminal and window mode. |
| Font | Terminal mode: documented only. Window mode: bundled | A terminal program cannot choose the terminal's font. |
| Window mode | `winit` 0.30 (stable) + `softbuffer` | Bitmap-style text needs no GPU. 0.31 is still beta. |
| Minimum nvim | 0.9.5 | What Ubuntu 24.04 ships. CI also runs the current stable. |
| Licence | MIT, written from scratch | far2l is GPLv2, so **no copying** its source, help or language files. Matching behaviour and colour values only. |

## 3. Neovim modes

| Setting | Command | Result |
|---|---|---|
| `bundled` (default) | `nvim --embed --clean -u <our init.lua>` | Our config only |
| `user` | `nvim --embed` | The user's normal setup, theme and plugins |
| a path | `nvim --embed -u <path>` | That file, with the normal runtime path |

- `--clean` matters: with `-u` alone, the user's `~/.config/nvim` stays on the
  runtime path, so their `plugin/` and `after/` files would leak in.
- The bundled files are compiled into the binary and written to the cache dir
  at start, in a folder named by content hash.
- Set by `--nvim-config`, else `config.toml`, else `bundled`.
- In `user` and path modes we **don't** change colours, options or mappings.
  Setting `far_keys = true` turns the Far F-keys on there too.
- `F3` view is the same thing with `-R` and `nomodifiable`. Files over 64 MB and
  binaries go to a built-in hex/text viewer instead (phase 3; v0.1 asks first for
  big files and opens binaries in nvim).

Bundled config: `far` colourscheme, Far-style status line, and `F2` save,
`F7` search, `F10`/`Esc Esc` quit with a save prompt. **It stays modal**: this is
Neovim wearing Far's colours, not an emulation of Far's editor.

If nvim is missing or too old, panels still work and `F4` shows a red dialog
saying what's wrong. If nvim crashes, we return to the panels with the error.

## 4. The look

Reference: far2l 2.6.0-beta, running in an 80x24 terminal.

```
╔═════════════ /home/me ═══════════════╗╔═════════════ /home/me ══════════18:27
║n      Name       │       Name        ║║n      Name       │       Name        ║
║..                │main.rs            ║║..                │main.rs            ║
║docs              │                   ║║docs              │                   ║
╟──────────────────┴───────────────────╢╟──────────────────┴───────────────────╢
║..                Up    26/12/26 18:24║║..                Up    26/12/26 18:24║
╚══════ 290 938 bytes in 5 files ══════╝╚══════ 290 938 bytes in 5 files ══════╝
~#                                                                             ↑
1Help   2UserMn 3View   4Edit   5Copy   6RenMov 7MkFold 8Delete 9ConfMn 10Quit
```

Default colour roles, from far2l's defaults:

| Element | Text on background |
|---|---|
| Panel text, box | light cyan on blue |
| Panel cursor, active title | black on cyan |
| Selected files, column titles | yellow on blue |
| Selected file under cursor | yellow on cyan |
| Menu | white on cyan, hotkeys yellow, current row on black |
| Dialog | black on light grey, inputs and focused button on cyan |
| Warning dialog | white on red |
| Editor text / status line | light cyan on blue / black on cyan |

RGB differs for text and background, so keep two tables:

- **Background:** blue `#000080`, cyan `#008080`, red `#800000`, light grey
  `#c0c0c0`, dark grey `#808080`, black `#000000`
- **Text:** light cyan `#00ffff`, yellow `#ffff00`, white `#ffffff`, light grey
  `#c0c0c0`, dark grey `#808080`, blue `#0028a0`, black `#000000`

Use truecolor when available, otherwise the 16 ANSI colours.

**Tone.** Short, dry, slightly bossy, always with a hotkey: "Make folder",
"Create the folder", `{ OK } [ Cancel ]`. No emoji, icons, or rounded corners.
All text lives in one file.

**Font.** Window mode bundles *IBM VGA 8x16* from the
[Oldschool PC Font Pack](https://int10h.org/oldschool-pc-fonts/) (CC BY-SA 4.0;
ship its licence and credit). Characters it lacks fall back to a system
monospace font. Box-drawing is painted by us so lines always join. The README
explains how to pick the same font in a terminal.

## 5. Layout

```
crates/
  nfar-core/   shared types: Event, Command, FileEntry, PanelState, Theme
  nfar-fs/     listing, sorting, selection, copy/move/delete jobs, watching
  nfar-ui/     panels, keybar, menus, dialogs, command line, theme
  nfar-nvim/   nvim process, RPC, grid, key translation, runtime/ (Lua)
  nfar-term/   pty shell behind the panels
  nfar-gui/    window mode: ratatui Backend, font drawing, input
  nfar/        binary: main loop, config, wiring
tests/golden/  expected screens
```

Rules that keep parallel work clean:

- Only `nfar` depends on everything. The others depend on `nfar-core` alone.
- UI never touches disk. It draws state and returns `Command`s.
- File jobs run on threads and report progress, conflicts and errors as `Event`s.
- `nfar-nvim` exposes `spawn`, `resize`, `input`, `grid`, `quit`; no msgpack leaks out.

## 6. Schedule: one lead, three parallel agents

### Phase 0: lead, alone

Workspace, `nfar-core` types, all dependencies pinned, stub crates that compile,
CI (`fmt`, `clippy -D warnings`, tests on Linux and macOS), golden-screen helper.

**Gate:** everything compiles and the shared types are frozen. Parallel work
does not start earlier; changing the types later costs all three agents.

### Phase 1: three agents, separate worktrees

| Agent | Owns | Delivers | Done when |
|---|---|---|---|
| **A: Files** | `nfar-fs` | Listing, sort modes, masks, selection, copy/move/delete/mkdir, conflict handling, trash, cancel, watching | Tests on temp dirs cover symlinks, permissions, cross-device moves, non-UTF-8 names, cancel mid-copy |
| **B: Skin** | `nfar-ui` | Panels (Brief, Medium, Full), keybar with Shift/Ctrl/Alt sets, top menu, dialogs, progress, command line | Golden screens match the reference at 80x24 and 120x40, in text **and** colour |
| **C: Neovim** | `nfar-nvim`, `nfar-term` | RPC, grid, cursor, input, mouse, three config modes, Lua theme, pty shell | Tests against real nvim: open, edit, save, resize, crash, and proof that bundled mode ignores user config |

Nobody edits outside their crates. A needed change to `nfar-core` goes to the lead.

### Phase 2: lead, alone

Wire up `nfar`, then drive the real binary in tmux: browse, copy, edit, save, quit.

**Gate: v0.1.** Usable daily in a terminal.

### Phase 3: three agents again

| Agent | Work |
|---|---|
| **A** | File search (`Alt+F7`), folder history, quick view, hex viewer, browsing inside zip and tar |
| **B** | `nfar-gui`: window, VGA font, box drawing, keyboard and mouse |
| **C** | User menu (`F2`), compare two files with nvim's diff mode, multiple open editors (`F12`), user-config polish |

### Phase 4: lead

Side-by-side check against far2l, performance pass, README, release builds. **v0.2.**

## 7. Targets

- Start to first screen under 50 ms; a 100,000-file folder listed under 500 ms.
- Keypress to screen under 16 ms in panels.
- `F4` to an editable file under 100 ms in bundled mode.

## 8. Risks

| Risk | Plan |
|---|---|
| **Losing user files** | Copy to a temp name, then rename. Never delete a source before the copy is verified. Trash by default, `Shift+Del` is permanent. |
| Terminals can't report every key (`Ctrl+1`, lone modifiers) | Use the kitty keyboard protocol where supported; every action is also in the `F9` menu. |
| Terminal grabs `F10` or `F11` | Everything can be remapped in `config.toml`. |
| User config blocks at startup with a prompt | Attach the UI and accept input right away, so the prompt is visible and answerable. |
| Wide characters and emoji break columns | One shared width function, tested with CJK, Cyrillic and combining marks. |
| Running shell commands from the panel | File names passed as arguments or quoted, never pasted into a command string. |

## 9. Already checked

- Bundled and user modes both attach through `--embed` with `ext_linegrid` on
  nvim 0.9.5. First frame of a tiny file with a minimal config: about 17 ms and
  11 ms, one run each. Not a benchmark, and plugins will slow user mode down.
- `-u` without `--clean` leaves the user's config dirs on the runtime path.
- Colours and roles were read from far2l's current source; screens from a live run.

- v0.1 passes its tests on Linux with nvim 0.9.5 and 0.13.0. On one Linux machine,
  15 runs each: first screen in 5 ms, `F4` to visible text in 22 ms (medians).

Not checked yet: window mode, whether the VGA font covers every character we draw,
zsh and fish as the shell behind the panels.

## References

[far2l](https://github.com/elfmz/far2l) ·
[Neovim UI events](https://neovim.io/doc/user/api-ui-events/) ·
[Oldschool PC Font Pack](https://int10h.org/oldschool-pc-fonts/)
