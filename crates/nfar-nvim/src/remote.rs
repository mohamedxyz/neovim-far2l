//! What is asked of a Neovim that is already running. File names travel as
//! arguments, never as part of a command.

use crate::rpc::field;
use crate::{Nvim, QuickfixItem, StartAt, Status, sys};
use rmpv::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const OPEN: &str = include_str!("../runtime/open.lua");
const QUICKFIX: &str = include_str!("../runtime/quickfix.lua");
/// How long a question may take before Neovim counts as busy.
const ANSWER: Duration = Duration::from_millis(300);

const UNSAVED: &str = "local names = {} \
    for _, b in ipairs(vim.api.nvim_list_bufs()) do \
      if vim.bo[b].buflisted and vim.bo[b].modified and vim.bo[b].buftype == '' then \
        names[#names + 1] = vim.api.nvim_buf_get_name(b) \
      end \
    end \
    return names";
const CURRENT: &str = "return vim.bo.buftype == '' and vim.api.nvim_buf_get_name(0) or ''";

fn exec(lua: &str, args: Vec<Value>) -> Vec<Value> {
    vec![lua.into(), Value::Array(args)]
}

fn number(n: u64) -> Value {
    n.min(i32::MAX as u64).into()
}

impl Nvim {
    /// Open another file in this Neovim. A changed buffer stays, hidden or not.
    /// Never blocks; whatever Neovim has to say about it, it says on its screen.
    pub fn open(&mut self, file: &Path, start: StartAt) {
        let (line, column) = match start {
            StartAt::Top => (0.into(), 0.into()),
            StartAt::End => (Value::from(-1), 0.into()),
            StartAt::Position(line, column) => (number(line.max(1)), number(column)),
        };
        // Back to normal mode. Typed, because this also gets past a "Press ENTER"
        // prompt, behind which requests wait; a dialog ignores these keys.
        self.rpc.send("nvim_input", vec![r"<C-\><C-N>".into()]);
        self.rpc.send("nvim_exec_lua", exec(OPEN, vec![self.name(file), line, column]));
    }

    /// The names of files with unsaved changes. `None` if Neovim is busy, such
    /// as with a question on screen, and does not answer at once.
    pub fn unsaved(&self) -> Option<Vec<String>> {
        let names = self.ask(UNSAVED, ANSWER)?;
        let name = |v: &Value| match v {
            Value::String(s) => Some(String::from_utf8_lossy(s.as_bytes()).into_owned()),
            _ => None,
        };
        names.as_array()?.iter().map(name).collect()
    }

    /// The file being edited, if it has a name and Neovim answers at once.
    pub fn current_file(&self) -> Option<PathBuf> {
        let Value::String(name) = self.ask(CURRENT, ANSWER)? else {
            return None;
        };
        let name = name.into_bytes();
        (!name.is_empty()).then(|| sys::os_string(name).into())
    }

    /// Fill the quickfix list, for `:cnext` and friends, with the `current`th
    /// (from 0) selected. Does not move the cursor.
    pub fn set_quickfix(&mut self, title: &str, items: &[QuickfixItem], current: usize) {
        let item = |item: &QuickfixItem| {
            // A NUL would turn the text into a blob, which the list refuses.
            let text = item.text.replace('\0', " ");
            let fields = [self.name(&item.file), number(item.line), number(item.column)];
            Value::Array(fields.into_iter().chain([text.into()]).collect())
        };
        let selected = current.min(items.len().saturating_sub(1)) + 1;
        let args = vec![
            title.replace('\0', " ").into(),
            Value::Array(items.iter().map(item).collect()),
            selected.into(),
        ];
        self.rpc.send("nvim_exec_lua", exec(QUICKFIX, args));
    }

    /// Any buffer with unsaved changes? Never blocks for long.
    pub fn is_modified(&mut self) -> bool {
        if self.status() != Status::Running {
            return false;
        }
        let lua = "for _, b in ipairs(vim.api.nvim_list_bufs()) do \
                   if vim.bo[b].buflisted and vim.bo[b].modified then return true end end \
                   return false";
        // At a prompt nvim cannot run the query, so assume the worst.
        self.ask(lua, crate::PROBE).and_then(|v| v.as_bool()).unwrap_or(true)
    }

    /// The whole name, as the bytes it is made of.
    fn name(&self, file: &Path) -> Value {
        Value::Binary(self.cwd.join(file).into_os_string().into_encoded_bytes())
    }

    /// Run `lua` and wait no longer than `patience` for what it returns.
    fn ask(&self, lua: &str, patience: Duration) -> Option<Value> {
        if self.status() != Status::Running {
            return None;
        }
        let deadline = Instant::now() + patience;
        // The one request that is answered while nvim waits for a key.
        let mode = self.rpc.call("nvim_get_mode", vec![], patience).ok()?;
        if field(&mode, "blocking").and_then(Value::as_bool) != Some(false) {
            return None;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        self.rpc.call("nvim_exec_lua", exec(lua, vec![]), left).ok()
    }
}
