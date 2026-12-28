//! `:Nfar` in a plain Neovim, with the plugin installed from this repository.

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const SCRIPT: &str = r#"
local function fail(why)
  local screen = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n')
  vim.fn.writefile(vim.split(why .. '\n' .. screen, '\n'), vim.env.TEST_RESULT)
  vim.cmd('cquit')
end
local function wait(what, test)
  if not vim.wait(45000, test, 20) then
    fail('timed out: ' .. what)
  end
end
local function shows(text)
  return function()
    return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n'):find(text, 1, true)
  end
end

require('nfar').setup({ program = vim.env.TEST_NFAR })
vim.cmd('Nfar ' .. vim.fn.fnameescape(vim.env.TEST_DIR))
wait('panels', shows('10Quit'))
local job = vim.b.terminal_job_id
vim.fn.chansend(job, '\27[B\27[2~\27[2~')
wait('selection', shows('in 2 files'))
vim.fn.chansend(job, '\27OS')
wait('the files', function()
  return vim.fn.expand('%:t') == 'b.txt'
end)
if #vim.api.nvim_list_tabpages() ~= 1 then
  fail('the tab is still open')
end
if vim.fn.bufexists(vim.env.TEST_DIR .. '/' .. vim.env.TEST_FIRST) == 0 then
  fail('the first file was not opened')
end
if vim.g.test_injected then
  fail('a file name ran as a command')
end
vim.fn.writefile({ 'passed' }, vim.env.TEST_RESULT)
vim.cmd('qall!')
"#;

#[test]
fn picks_files_from_inside_neovim() {
    let root = tempfile::TempDir::new().unwrap();
    let first = if cfg!(windows) { "a b.txt" } else { "a\nlet g:test_injected = 1 | x.txt" };
    let dir = root.path().join("files");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(first), "alpha\n").unwrap();
    fs::write(dir.join("b.txt"), "beta\n").unwrap();
    let script = root.path().join("test.lua");
    fs::write(&script, SCRIPT).unwrap();
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    // Neovim does not take the verbatim form that Windows returns.
    let repository = repository.to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
    let result = root.path().join("result");
    // In a terminal of its own, not headless: on Windows, what runs in a
    // headless Neovim's terminal writes to Neovim's own output instead.
    let size = PtySize { rows: 32, cols: 100, pixel_width: 0, pixel_height: 0 };
    let pty = native_pty_system().openpty(size).unwrap();
    let mut nvim = CommandBuilder::new("nvim");
    nvim.args(["--clean", "-i", "NONE", "--cmd"]);
    nvim.arg("lua vim.opt.runtimepath:prepend(vim.env.TEST_REPOSITORY)");
    nvim.args(["-c", "luafile $TEST_SCRIPT"]);
    nvim.cwd(root.path());
    nvim.env("TERM", "xterm-256color");
    nvim.env("TEST_REPOSITORY", repository);
    nvim.env("TEST_SCRIPT", &script);
    nvim.env("TEST_RESULT", &result);
    nvim.env("TEST_NFAR", env!("CARGO_BIN_EXE_nfar"));
    nvim.env("TEST_DIR", &dir);
    nvim.env("TEST_FIRST", first);
    nvim.env("XDG_CONFIG_HOME", root.path().join("config"));
    nvim.env("XDG_CACHE_HOME", root.path().join("cache"));
    let mut child = pty.slave.spawn_command(nvim).expect("Neovim is needed for this test");
    let mut reader = pty.master.try_clone_reader().unwrap();
    let mut writer = pty.master.take_writer().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            // The Windows console waits for this answer before it shows anything.
            if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                let _ = writer.write_all(b"\x1b[1;1R");
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(100);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let result = fs::read_to_string(&result).unwrap_or_else(|e| format!("no result: {e}"));
    assert_eq!(result.trim(), "passed");
}
