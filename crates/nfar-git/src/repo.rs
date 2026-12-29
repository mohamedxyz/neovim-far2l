//! Questions about one working tree.

use crate::run::Runner;
use crate::status::{self, Status, os_string};
use crate::{Change, Tree};
use anyhow::{Context, Result, bail};
use nfar_core::Mark;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where a folder stands in a working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// The top of the tree with all links resolved: one for each tree.
    pub top: PathBuf,
    /// The top as seen from the folder's own path.
    pub root: PathBuf,
    /// The folder and where below the top it is, when `root` can't say.
    pub alias: Option<(PathBuf, PathBuf)>,
}

/// `None` outside a working tree.
pub fn locate(runner: &Runner, dir: &Path) -> Result<Option<Location>> {
    let out = runner.run(dir, &["rev-parse", "--is-inside-work-tree", "--show-cdup"])?;
    let mut lines = out.stdout.split(|&b| b == b'\n');
    if !out.status.success() || lines.next() != Some(b"true") {
        return Ok(None);
    }
    // `../` for each folder up to the top. Unlike the paths git prints, going up
    // from our own path keeps its form.
    let up = lines.next().unwrap_or_default().split(|&b| b == b'/').filter(|p| *p == b"..");
    let up = up.count();
    let real = dir.canonicalize()?;
    let top = plain(real.ancestors().nth(up).context("git went above the root")?);
    let same = |root: &&Path| root.canonicalize().is_ok_and(|r| plain(&r) == top);
    Ok(Some(match dir.ancestors().nth(up).filter(same) {
        Some(root) => Location { root: root.to_path_buf(), top, alias: None },
        // A link led into the middle of the tree.
        None => {
            let below = plain(&real).strip_prefix(&top)?.to_path_buf();
            Location { root: top.clone(), top, alias: Some((dir.to_path_buf(), below)) }
        }
    }))
}

/// Windows spells resolved paths `\\?\C:\...`, which nobody else does.
fn plain(path: &Path) -> PathBuf {
    let verbatim = path.to_str().filter(|_| cfg!(windows)).and_then(|p| p.strip_prefix(r"\\?\"));
    match verbatim {
        Some(rest) if rest.get(1..2) == Some(":") => rest.into(),
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}").into(),
            None => path.to_path_buf(),
        },
        None => path.to_path_buf(),
    }
}

/// Ask what has changed in the tree at `root`.
pub fn status(runner: &Runner, root: &Path) -> Result<Status> {
    let mut args = filter_overrides(runner, root)?;
    let status = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--ahead-behind",
        "-z",
        "--untracked-files=normal",
        "--renames",
        // Looking inside a submodule would run git there, under its own settings.
        "--ignore-submodules=dirty",
    ];
    args.extend(status.map(OsString::from));
    Ok(status::parse(&runner.run(root, &args)?.success()?))
}

/// Filters are programs that `git status` runs on changed files. Those the
/// repository itself names give way to the user's own, or to none.
pub fn filter_overrides(runner: &Runner, root: &Path) -> Result<Vec<OsString>> {
    let query = ["config", "--show-scope", "-z", "--get-regexp", r"^filter\."];
    let out = runner.run(root, &query)?;
    // 1 means that nothing matched.
    if out.status.code() == Some(1) {
        return Ok(Vec::new());
    }
    overrides(&out.success()?)
}

/// `-c` arguments from the `scope NUL name LF value NUL` records of the filters.
fn overrides(settings: &[u8]) -> Result<Vec<OsString>> {
    let mut trusted = HashMap::new();
    let mut suspect = BTreeSet::new();
    let mut records = settings.split(|&b| b == 0);
    while let (Some(scope), Some(setting)) = (records.next(), records.next()) {
        let mut parts = setting.splitn(2, |&b| b == b'\n');
        let key = parts.next().unwrap_or_default();
        let value = parts.next().unwrap_or_default();
        let Some(dot) = key.iter().rposition(|&b| b == b'.') else { continue };
        if matches!(scope, b"system" | b"global" | b"command") {
            trusted.insert(key.to_vec(), value.to_vec());
        } else {
            suspect.insert(key.to_vec());
            // A missing program must not be an error once it is turned off.
            suspect.insert([&key[..dot], b".required"].concat());
        }
    }
    let mut args = Vec::new();
    // Only what the repository set: even an empty `process` overrides `clean`.
    for key in suspect {
        // `-c` would take what follows a `=` in the name for the value.
        if key.contains(&b'=') {
            bail!("a filter of this repository cannot be turned off");
        }
        let off: &[u8] = if key.ends_with(b".required") { b"false" } else { b"" };
        let value = trusted.get(&key).map_or(off, Vec::as_slice);
        args.push("-c".into());
        args.push(os_string(&[&key[..], b"=", value].concat()));
    }
    Ok(args)
}

/// The tree as seen from `location`.
pub fn tree(status: &Status, location: &Location) -> Tree {
    let root = &location.root;
    let mut marks: HashMap<PathBuf, Mark> = HashMap::new();
    let mut untracked = HashSet::new();
    let mut changes = Vec::with_capacity(status.entries.len());
    for entry in &status.entries {
        for path in entry.path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            match marks.get_mut(path) {
                Some(mark) => *mark = entry.mark.min(*mark),
                None => {
                    marks.insert(path.to_path_buf(), entry.mark);
                }
            }
        }
        if entry.folder {
            untracked.insert(entry.path.clone());
        }
        changes.push(Change {
            path: root.join(&entry.path),
            mark: entry.mark,
            deleted: entry.deleted,
            was: entry.was.as_ref().map(|was| root.join(was)),
        });
    }
    changes.sort_by(|a, b| {
        let conflicts_first = (b.mark == Mark::Conflict).cmp(&(a.mark == Mark::Conflict));
        conflicts_first.then_with(|| a.path.cmp(&b.path))
    });
    Tree {
        root: root.clone(),
        branch: status.branch.clone(),
        ahead: status.ahead,
        behind: status.behind,
        changes,
        marks,
        untracked,
        alias: location.alias.clone(),
    }
}

pub fn last_committed(runner: &Runner, file: &Path) -> Result<Vec<u8>> {
    // The folder of a deleted file may be gone as well.
    let folder = file.ancestors().skip(1).find(|f| f.as_os_str().is_empty() || f.is_dir());
    let folder = folder.context("no folder to look in")?;
    let below = file.strip_prefix(folder)?;
    let folder = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };

    let ask = ["rev-parse", "--is-inside-work-tree", "--show-prefix"];
    let out = runner.run(folder, &ask)?.success()?;
    let Some(prefix) = out.strip_prefix(b"true\n") else {
        bail!("{} is not in a working tree", file.display());
    };
    // Where the file is from the top of the tree, as git writes it.
    let mut name = prefix.strip_suffix(b"\n").unwrap_or(prefix).to_vec();
    let below: Vec<&[u8]> = below.iter().map(|part| part.as_encoded_bytes()).collect();
    name.extend(below.join(&b'/'));

    // Without a first commit, nothing was there.
    let head = runner.run(folder, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    if !head.status.success() {
        return Ok(Vec::new());
    }
    if let Some(content) = committed(runner, folder, &name)? {
        return Ok(content);
    }
    match renamed_from(runner, folder, &name)? {
        Some(old) => Ok(committed(runner, folder, &old)?.unwrap_or_default()),
        None => Ok(Vec::new()),
    }
}

/// The bytes of the file `name` in HEAD, as stored: no filter or textconv runs.
fn committed(runner: &Runner, folder: &Path, name: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut args: Vec<OsString> =
        ["--literal-pathspecs", "ls-tree", "-z", "--full-tree", "HEAD", "--"]
            .map(OsString::from)
            .into();
    args.push(os_string(name));
    let listing = runner.run(folder, &args)?.success()?;
    // One entry at most, `mode type id<TAB>name`. The name isn't compared: git
    // may spell it another way than we asked, as it does with accents on a Mac.
    let id = listing.split(|&b| b == 0).find_map(|entry| {
        let tab = entry.iter().position(|&b| b == b'\t')?;
        let mut fields = entry[..tab].split(|&b| b == b' ').skip(1);
        let (kind, id) = (fields.next()?, fields.next()?);
        (kind == b"blob").then(|| os_string(id))
    });
    let Some(id) = id else {
        return Ok(None);
    };
    let args = [OsString::from("cat-file"), "blob".into(), id];
    Ok(Some(runner.run(folder, &args)?.success()?))
}

/// The committed name of a file that is staged under another one.
fn renamed_from(runner: &Runner, folder: &Path, name: &[u8]) -> Result<Option<Vec<u8>>> {
    let args = ["diff-index", "--cached", "--find-renames", "--name-status", "-z", "HEAD"];
    let out = runner.run(folder, &args)?.success()?;
    let mut fields = out.split(|&b| b == 0);
    while let Some(state) = fields.next() {
        let Some(path) = fields.next() else { break };
        // Renames and copies name two files.
        if (state.starts_with(b"R") || state.starts_with(b"C")) && fields.next() == Some(name) {
            return Ok(Some(path.to_vec()));
        }
    }
    Ok(None)
}
