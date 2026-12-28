//! `:Nfar` in a plain Neovim, with the plugin installed from this repository.

use std::fs;
use std::path::Path;
use std::process::Command;

const SCRIPT: &str = r#"
local function fail(why)
  local screen = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n')
  io.stderr:write(why .. '\n' .. screen .. '\n')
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

vim.g.test_injected = nil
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
    let mut nvim = Command::new("nvim");
    nvim.args(["--headless", "--clean", "-i", "NONE", "--cmd"])
        .arg("lua vim.opt.runtimepath:prepend(vim.env.TEST_REPOSITORY)")
        .args(["-c", "set lines=30 columns=100", "-c", "luafile $TEST_SCRIPT"])
        .current_dir(root.path())
        .env("TEST_REPOSITORY", repository)
        .env("TEST_SCRIPT", &script)
        .env("TEST_NFAR", env!("CARGO_BIN_EXE_nfar"))
        .env("TEST_DIR", &dir)
        .env("TEST_FIRST", first)
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_CACHE_HOME", root.path().join("cache"));
    let output = nvim.output().expect("Neovim is needed for this test");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
