//! Everything that has changed since some commit: committed, staged or neither.
//! For reading through what somebody else did, and for putting parts of it back.

use crate::patch::{self, Line, LineKind, Patch};
use crate::repo::{self, filter_overrides};
use crate::run::Runner;
use crate::status::{self, os_string};
use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// New files above this size are neither counted nor shown.
const BIG: u64 = 8 << 20;
/// Files above this size are not read: they can't be put back, and count as
/// changed when they are written to.
const HUGE: u64 = 64 << 20;
/// A file written this recently may be written again without a sign of it.
const FRESH: Duration = Duration::from_secs(2);
/// How many names one git is given.
const CHUNK: usize = 100;
/// How many commits are offered to compare with.
const COMMITS: usize = 12;

/// What to compare the files with.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Against {
    /// The start of the branch if it has commits of its own, or else the last commit.
    #[default]
    Auto,
    LastCommit,
    /// Where this branch left the one it came from.
    Branch,
    Commit(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Changed,
    New,
    Deleted,
    Renamed,
    Conflict,
    /// Another repository, or another working tree, inside this one.
    Repository,
}

/// A file that is not as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Both below the root of the tree.
    pub path: PathBuf,
    pub was: Option<PathBuf>,
    pub kind: Kind,
    /// Lines added and removed, where that can be said.
    pub lines: Option<(usize, usize)>,
    /// Another number as soon as the file, or what it is compared with, is another.
    pub print: u64,
    /// The blob it is compared with, if any.
    old: String,
}

impl File {
    /// Its print with this content. New files are the same, staged or not.
    fn print_with(&self, content: u64) -> u64 {
        let old = if self.is_new() { "" } else { &self.old };
        print(&[old.as_bytes(), &content.to_le_bytes()])
    }

    /// Whether there is nothing to compare it with.
    fn is_new(&self) -> bool {
        self.old.bytes().all(|b| b == b'0')
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub root: PathBuf,
    pub branch: String,
    /// The commit that the files are compared with, or the empty tree.
    pub commit: String,
    /// That commit in words.
    pub since: String,
    /// Never `Auto`.
    pub against: Against,
    /// Conflicts first, then by path.
    pub files: Vec<File>,
}

/// What was read of files that have not been touched since.
#[derive(Default)]
pub(crate) struct Cache {
    read: Read,
    /// The commit where the branch starts, with the HEAD that it was found for.
    start: Option<(String, Option<Start>)>,
}

type Read = HashMap<PathBuf, (Stamp, Facts)>;

/// When it was written, its size, and whether it is a program.
type Stamp = (SystemTime, u64, bool);

#[derive(Clone, Copy)]
struct Facts {
    print: u64,
    lines: Option<usize>,
}

#[derive(Clone)]
struct Start {
    commit: String,
    name: String,
    /// Commits since then.
    since: usize,
}

/// A commit that can be compared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub subject: String,
}

/// A folder where a branch of the repository is checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    /// Commits since the branch started, if that can be told.
    pub commits: Option<usize>,
    /// Files not as in its last commit, if git could tell.
    pub changes: Option<usize>,
}

fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim_end().to_owned()
}

/// The id that `name` stands for, if it is there.
fn resolve(runner: &Runner, root: &Path, name: &str) -> Result<Option<String>> {
    let out = runner.run(root, &["rev-parse", "--verify", "--quiet", name])?;
    Ok(out.status.success().then(|| line(&out.stdout)))
}

/// Where the branch left the nearest of the branches that others start from.
fn branch_start(runner: &Runner, root: &Path, branch: &str) -> Result<Option<Start>> {
    let head = "refs/remotes/origin/HEAD";
    let main = runner.run(root, &["symbolic-ref", "--quiet", "--short", head])?;
    let mut names = vec![line(&main.stdout)];
    names.extend(["origin/main", "origin/master", "main", "master"].map(String::from));
    let mut best: Option<Start> = None;
    for name in names.into_iter().filter(|n| !n.is_empty() && n != branch) {
        let space = if name.starts_with("origin/") { "refs/remotes" } else { "refs/heads" };
        let out = runner.run(root, &["merge-base", "HEAD", &format!("{space}/{name}")])?;
        if !out.status.success() {
            continue;
        }
        let commit = line(&out.stdout);
        let count = ["rev-list", "--count", &format!("{commit}..HEAD")].map(String::from);
        let since = line(&runner.run(root, &count)?.success()?).parse().unwrap_or(0);
        if best.as_ref().is_none_or(|b| since < b.since) {
            best = Some(Start { commit, name, since });
        }
    }
    Ok(best)
}

/// The changes in the tree at `root`.
pub(crate) fn review(
    runner: &Runner,
    root: &Path,
    against: &Against,
    cache: &mut Cache,
) -> Result<Review> {
    let head = resolve(runner, root, "HEAD")?;
    let on = runner.run(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let branch = match (&head, on.status.success()) {
        (_, true) => line(&on.stdout),
        (Some(id), false) => format!("({})", short(id)),
        (None, false) => String::new(),
    };
    let last = |files| -> Result<Review> {
        let commit = match &head {
            Some(id) => id.clone(),
            // The id of nothing, whatever the kind of ids this repository has.
            None => line(&runner.run(root, &["hash-object", "-t", "tree", "--stdin"])?.success()?),
        };
        let since = if head.is_some() { "the last commit" } else { "the start" }.to_owned();
        let (root, branch) = (root.to_owned(), branch.clone());
        Ok(Review { root, branch, commit, since, against: Against::LastCommit, files })
    };
    let with = |mut review: Review, cache: &mut Cache| -> Result<Review> {
        review.files = files(runner, root, &review.commit, cache)?;
        Ok(review)
    };

    if let Against::Commit(id) = against {
        let mut review = last(Vec::new())?;
        review.commit = resolve(runner, root, &format!("{id}^{{commit}}"))?
            .context("that commit is no longer there")?;
        review.since = short(id).to_owned();
        review.against = against.clone();
        return with(review, cache);
    }
    let start = match (&head, &cache.start) {
        (None, _) => None,
        _ if *against == Against::LastCommit => None,
        (Some(head), Some((of, start))) if of == head => start.clone(),
        (Some(head), _) => {
            let start = branch_start(runner, root, &branch)?;
            cache.start = Some((head.clone(), start.clone()));
            start
        }
    };
    // A branch of its own is one piece of work, and is looked at as such.
    let own = |s: &Start| s.since > 0 && s.name.trim_start_matches("origin/") != branch;
    let work = *against == Against::Auto && start.as_ref().is_some_and(own);
    if *against != Against::Branch && !work {
        let review = with(last(Vec::new())?, cache)?;
        if *against == Against::LastCommit || !review.files.is_empty() {
            return Ok(review);
        }
    }
    match start {
        Some(start) if start.since > 0 || *against == Against::Branch => {
            let mut review = last(Vec::new())?;
            review.commit = start.commit;
            review.since = start.name;
            review.against = Against::Branch;
            with(review, cache)
        }
        None if *against == Against::Branch => {
            bail!("There is no main or master branch that this one could have started from.")
        }
        _ => last(Vec::new()),
    }
}

fn short(id: &str) -> &str {
    id.get(..7).unwrap_or(id)
}

/// Comparing with the files on the disk, in a way that settings don't change.
fn diff_args(runner: &Runner, root: &Path) -> Result<Vec<OsString>> {
    let mut args = filter_overrides(runner, root)?;
    let diff = [
        "--literal-pathspecs",
        "diff",
        "--no-color",
        // Both would be programs that the repository chooses.
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--find-renames",
        "--submodule=short",
        "--ignore-submodules=dirty",
    ];
    args.extend(diff.map(OsString::from));
    Ok(args)
}

fn files(runner: &Runner, root: &Path, commit: &str, cache: &mut Cache) -> Result<Vec<File>> {
    let mut args = diff_args(runner, root)?;
    args.extend(["--raw", "--numstat", "-z", "--no-abbrev", commit, "--"].map(OsString::from));
    let mut files = parse(&runner.run(root, &args)?.success()?);
    // Seen from the disk, a conflict is a change like any other.
    let unmerged = runner.run(root, &["ls-files", "--unmerged", "-z"])?.success()?;
    let names = unmerged.split(|&b| b == 0).filter_map(|e| e.splitn(2, |&b| b == b'\t').nth(1));
    let unmerged: HashSet<PathBuf> = names.map(status::path).collect();
    for file in files.iter_mut().filter(|f| unmerged.contains(&f.path)) {
        file.kind = Kind::Conflict;
    }
    let known: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();

    let others = ["ls-files", "--others", "--exclude-standard", "-z"];
    let others = runner.run(root, &others)?.success()?;
    for name in others.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let path = status::path(name);
        if known.contains(&path) {
            continue;
        }
        let kind = if name.ends_with(b"/") { Kind::Repository } else { Kind::New };
        files.push(File { path, was: None, kind, lines: None, print: 0, old: String::new() });
    }

    let mut read = HashMap::new();
    for file in &mut files {
        let facts = facts(root, &file.path, &mut cache.read, &mut read);
        file.print = file.print_with(facts.print);
        if file.kind == Kind::New && file.lines.is_none() && file.old.is_empty() {
            file.lines = facts.lines.map(|n| (n, 0));
        }
    }
    // Only what is still of use.
    cache.read = read;
    files.sort_by(|a, b| {
        let conflicts_first = (b.kind == Kind::Conflict).cmp(&(a.kind == Kind::Conflict));
        conflicts_first.then_with(|| a.path.cmp(&b.path))
    });
    Ok(files)
}

/// The records of `--raw`, and after them those of `--numstat`.
fn parse(text: &[u8]) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    let mut counts: HashMap<PathBuf, (usize, usize)> = HashMap::new();
    let mut records = text.split(|&b| b == 0);
    while let Some(record) = records.next() {
        if let Some(raw) = record.strip_prefix(b":") {
            let fields: Vec<&[u8]> = raw.split(|&b| b == b' ').collect();
            let &[old_mode, new_mode, old, _, state] = &fields[..] else { break };
            let Some(mut path) = records.next().map(status::path) else { break };
            let mut was = None;
            if matches!(state.first(), Some(b'R' | b'C')) {
                let Some(new) = records.next().map(status::path) else { break };
                was = (state[0] == b'R').then_some(std::mem::replace(&mut path, new));
            }
            let kind = match state.first() {
                _ if old_mode == b"160000" || new_mode == b"160000" => Kind::Repository,
                Some(b'A' | b'C') => Kind::New,
                Some(b'D') => Kind::Deleted,
                Some(b'R') => Kind::Renamed,
                Some(b'U') => Kind::Conflict,
                _ => Kind::Changed,
            };
            // A conflict is listed a second time, with how the file differs.
            let old = line(old);
            if let Some(known) = files.last_mut().filter(|f| f.path == path) {
                (known.kind, known.old) = (Kind::Conflict, old);
                continue;
            }
            files.push(File { path, was, kind, lines: None, print: 0, old });
        } else {
            let mut fields = record.splitn(3, |&b| b == b'\t');
            let mut number = || line(fields.next().unwrap_or_default()).parse().ok();
            let (added, removed) = (number(), number());
            let Some(name) = fields.next() else { continue };
            let path = if name.is_empty() { records.nth(1).unwrap_or_default() } else { name };
            // Binary files have a dash for each.
            if let (Some(added), Some(removed)) = (added, removed) {
                counts.insert(status::path(path), (added, removed));
            }
        }
    }
    for file in &mut files {
        file.lines = counts.get(&file.path).copied();
    }
    files
}

/// Read the file, unless it is known to be as it was.
fn facts(root: &Path, path: &Path, old: &mut Read, new: &mut Read) -> Facts {
    let full = root.join(path);
    let meta = fs::symlink_metadata(&full).ok();
    let stamp = meta.as_ref().and_then(|m| {
        let time = m.modified().ok()?;
        Some((time, m.len(), executable(&m.permissions())))
    });
    if let (Some(stamp), Some(known)) = (stamp, old.remove(path))
        && stamp == known.0
    {
        new.insert(path.to_owned(), known);
        return known.1;
    }
    let facts = match Content::read(&full) {
        Ok(content) => Facts { print: print_of(content.as_ref()), lines: count(content.as_ref()) },
        // Where it can't be read, when it was written has to do.
        Err(_) => Facts { print: print(&[format!("{stamp:?}").as_bytes()]), lines: None },
    };
    if let Some(stamp) = stamp
        && stamp.0.elapsed().is_ok_and(|age| age > FRESH)
    {
        new.insert(path.to_owned(), (stamp, facts));
    }
    facts
}

fn count(content: Option<&Content>) -> Option<usize> {
    match content? {
        Content::File(bytes, _) if !patch::is_binary(bytes) && bytes.len() as u64 <= BIG => {
            Some(bytes.split_inclusive(|&b| b == b'\n').count())
        }
        Content::Link(_) => Some(1),
        _ => None,
    }
}

/// FNV-1a: it only has to notice changes, and to be the same tomorrow.
fn print(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for part in parts {
        // A byte after each, so that moving one over is a change as well.
        for &byte in part.iter().chain(&[0xff]) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn print_of(content: Option<&Content>) -> u64 {
    match content {
        None => 0,
        Some(Content::File(bytes, permissions)) => {
            print(&[b"file", bytes, &[u8::from(executable(permissions))]])
        }
        Some(Content::Link(to)) => print(&[b"link", to.as_os_str().as_encoded_bytes()]),
    }
}

#[cfg(unix)]
fn executable(permissions: &fs::Permissions) -> bool {
    std::os::unix::fs::PermissionsExt::mode(permissions) & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Permissions) -> bool {
    false
}

/// What is at a path.
enum Content {
    File(Vec<u8>, fs::Permissions),
    Link(PathBuf),
}

impl Content {
    /// `None` when nothing is there.
    fn read(path: &Path) -> Result<Option<Self>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e)
                if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        if meta.is_symlink() {
            return Ok(Some(Content::Link(fs::read_link(path)?)));
        }
        // Reading a pipe would never end.
        if !meta.is_file() {
            bail!("This is not a file.");
        }
        if meta.len() > HUGE {
            bail!("This file is too large for that.");
        }
        Ok(Some(Content::File(fs::read(path)?, meta.permissions())))
    }

    /// All or nothing, in the place of what is there.
    fn write(&self, path: &Path) -> Result<()> {
        let folder = path.parent().context("no folder to write to")?;
        fs::create_dir_all(folder)?;
        match self {
            Content::File(bytes, permissions) => {
                let mut temp =
                    tempfile::Builder::new().prefix(".nfar-").suffix(".tmp").tempfile_in(folder)?;
                temp.write_all(bytes)?;
                temp.as_file().set_permissions(permissions.clone())?;
                temp.as_file().sync_all()?;
                temp.persist(path)?;
            }
            Content::Link(to) => {
                if fs::symlink_metadata(path).is_ok() {
                    fs::remove_file(path)?;
                }
                #[cfg(unix)]
                std::os::unix::fs::symlink(to, path)?;
                #[cfg(windows)]
                std::os::windows::fs::symlink_file(to, path)?;
            }
        }
        Ok(())
    }
}

/// How the file differs, line by line.
pub(crate) fn patch(runner: &Runner, review: &Review, file: &File) -> Result<Patch> {
    let mut patch = Patch { path: file.path.clone(), print: file.print, ..Patch::default() };
    if file.kind == Kind::Repository {
        patch.remark = "This is a repository of its own.".into();
        return Ok(patch);
    }
    // Git has nothing to say about files that it does not know.
    if file.kind == Kind::New && file.old.is_empty() {
        match Content::read(&review.root.join(&file.path))? {
            Some(Content::File(bytes, _)) if bytes.len() as u64 > BIG => {
                patch.remark = "This file is too large to show here.".into();
            }
            Some(Content::File(bytes, _)) => patch.all_new(&bytes),
            Some(Content::Link(to)) => {
                patch.remark = format!("A link to {}", to.display());
            }
            None => patch.remark = "It is no longer there.".into(),
        }
        return Ok(patch);
    }
    let mut args = diff_args(runner, &review.root)?;
    let how = ["--patch", "--unified=3", "--inter-hunk-context=0", &review.commit, "--"];
    args.extend(how.map(OsString::from));
    args.extend(file.was.iter().chain([&file.path]).map(|p| name(p)));
    patch.parse(&runner.run(&review.root, &args)?.success()?);
    Ok(patch)
}

/// A path as git writes it.
fn name(path: &Path) -> OsString {
    let parts: Vec<&[u8]> = path.iter().map(|part| part.as_encoded_bytes()).collect();
    os_string(&parts.join(&b'/'))
}

/// The file as it was, before any filter; empty if it was not there.
pub(crate) fn older(runner: &Runner, review: &Review, file: &File) -> Result<Vec<u8>> {
    if file.is_new() {
        return Ok(Vec::new());
    }
    runner.run(&review.root, &["cat-file", "blob", &file.old])?.success()
}

// ---- putting things back ----

/// What is needed to take a rejection back.
pub struct Rejected {
    root: PathBuf,
    /// The first is the one to speak of.
    files: Vec<Before>,
}

struct Before {
    path: PathBuf,
    content: Option<Content>,
    /// Mode and blob in the index.
    staged: Option<String>,
    /// The print of what the rejection left there.
    after: u64,
}

impl Rejected {
    pub fn path(&self) -> &Path {
        self.files.first().map_or(Path::new(""), |f| &f.path)
    }
}

/// `Err` if the file is not as it was when it was looked at.
fn check(root: &Path, file: &File) -> Result<()> {
    let now = print_of(Content::read(&root.join(&file.path))?.as_ref());
    if file.print_with(now) != file.print {
        bail!("It has changed in the meantime. Have another look first.");
    }
    Ok(())
}

fn before(runner: &Runner, root: &Path, path: &Path) -> Result<Before> {
    let mut args: Vec<OsString> =
        ["--literal-pathspecs", "ls-files", "--stage", "-z", "--"].map(OsString::from).into();
    args.push(name(path));
    let listing = runner.run(root, &args)?.success()?;
    // `mode blob stage<TAB>name`
    let staged = listing.split(|&b| b == 0).find_map(|entry| {
        let entry = line(entry.split(|&b| b == b'\t').next()?);
        let mut fields = entry.split(' ');
        Some(format!("{},{}", fields.next()?, fields.next()?))
    });
    let content = Content::read(&root.join(path))?;
    Ok(Before { path: path.to_owned(), content, staged, after: 0 })
}

/// Git would clear away whatever is in the way of a file it puts back.
fn nothing_in_the_way(root: &Path, path: &Path) -> Result<()> {
    if fs::symlink_metadata(root.join(path)).is_ok_and(|m| m.is_dir()) {
        bail!("There is a folder of that name now.");
    }
    let mut folder = root.to_owned();
    for part in path.parent().into_iter().flatten() {
        folder.push(part);
        if fs::symlink_metadata(&folder).is_ok_and(|m| !m.is_dir()) {
            bail!("{} is no longer a folder.", folder.display());
        }
    }
    Ok(())
}

fn update_index(runner: &Runner, root: &Path, args: Vec<OsString>) -> Result<()> {
    let mut all = filter_overrides(runner, root)?;
    all.push("update-index".into());
    all.extend(args);
    runner.run(root, &all)?.success().map(|_| ())
}

/// Make the file what it was in `commit`, on the disk and in the index. New files
/// are given to `remove`.
pub(crate) fn reject(
    runner: &Runner,
    review: &Review,
    file: &File,
    remove: impl FnOnce(&Path) -> Result<()>,
) -> Result<Rejected> {
    let root = &review.root;
    match file.kind {
        Kind::Conflict => bail!("Both sides have changed it. Edit it to settle that first."),
        Kind::Repository => bail!("This is a repository of its own."),
        _ => {}
    }
    check(root, file)?;
    let added = matches!(file.kind, Kind::New | Kind::Renamed);
    let back = if file.kind == Kind::New { None } else { file.was.as_ref().or(Some(&file.path)) };
    if let Some(back) = back {
        nothing_in_the_way(root, back)?;
    }
    let mut files = vec![before(runner, root, &file.path)?];
    if let Some(was) = &file.was {
        let was = before(runner, root, was)?;
        if was.content.is_some() {
            bail!("There is another file with its old name now.");
        }
        files.push(was);
    }

    // First, as this is what can fail with everything still in place.
    if let Some(back) = back {
        let mut args = filter_overrides(runner, root)?;
        args.extend(["--literal-pathspecs", "restore", "--staged", "--worktree"].map(Into::into));
        args.extend([format!("--source={}", review.commit).into(), "--".into(), name(back)]);
        runner.run(root, &args)?.success()?;
    }
    if added {
        let full = root.join(&file.path);
        if fs::symlink_metadata(&full).is_ok() {
            remove(&full)?;
        }
        update_index(runner, root, vec!["--force-remove".into(), "--".into(), name(&file.path)])?;
    }
    for file in &mut files {
        file.after = print_of(Content::read(&root.join(&file.path))?.as_ref());
    }
    Ok(Rejected { root: root.clone(), files })
}

/// Put back what one hunk has changed. `hunk` is its header and the lines after it.
pub(crate) fn reject_hunk(
    runner: &Runner,
    review: &Review,
    file: &File,
    hunk: &[Line],
) -> Result<Rejected> {
    let root = &review.root;
    check(root, file)?;
    let mut before = before(runner, root, &file.path)?;
    let Some(Content::File(bytes, permissions)) = &before.content else {
        bail!("Only a file can be put back in part.");
    };
    let new = Content::File(without(bytes, hunk)?, permissions.clone());

    // What was staged as a whole stays so.
    let mut args = diff_args(runner, root)?;
    args.extend(["--quiet", "--"].map(OsString::from));
    args.push(name(&file.path));
    let staged = before.staged.is_some() && runner.run(root, &args)?.status.success();
    new.write(&root.join(&file.path))?;
    before.after = print_of(Some(&new));
    let rejected = Rejected { root: root.clone(), files: vec![before] };
    if staged {
        update_index(runner, root, vec!["--".into(), name(&file.path)])?;
    }
    Ok(rejected)
}

/// The text with the lines of the hunk as they were.
fn without(bytes: &[u8], hunk: &[Line]) -> Result<Vec<u8>> {
    let moved = "It does not match the file any more. Have another look first.";
    let (Some(head), lines) = (hunk.first(), hunk.get(1..).unwrap_or_default()) else {
        bail!(moved);
    };
    let new = || lines.iter().filter(|l| l.kind != LineKind::Removed);
    let count = new().count();
    let start = head.new.unwrap_or_default() as usize;
    // With no lines left, the number is that of the line before.
    let start = if count == 0 { start } else { start.saturating_sub(1) };
    let text: Vec<&[u8]> = bytes.split_inclusive(|&b| b == b'\n').collect();
    let here = text.get(start..start + count).context(moved)?;

    // Git may store other line ends than the file has.
    let bare = |line: &[u8]| -> Vec<u8> {
        match line.strip_suffix(b"\r\n") {
            Some(line) => [line, b"\n"].concat(),
            None => line.to_vec(),
        }
    };
    let returns = text.iter().any(|l| l.ends_with(b"\r\n"))
        && !lines.iter().any(|l| l.text.ends_with(b"\r\n"));
    let same = |(a, b): (&&[u8], &Line)| {
        if returns { bare(a) == b.text } else { **a == b.text[..] }
    };
    if !here.iter().zip(new()).all(same) {
        bail!(moved);
    }
    let mut out = text[..start].concat();
    let mut here = here.iter();
    for line in lines {
        match line.kind {
            LineKind::Same => out.extend(*here.next().context(moved)?),
            LineKind::Added => _ = here.next(),
            LineKind::Removed if returns && line.text.ends_with(b"\n") => {
                out.extend(&line.text[..line.text.len() - 1]);
                out.extend(b"\r\n");
            }
            LineKind::Removed => out.extend(&line.text),
            LineKind::Hunk => bail!(moved),
        }
    }
    out.extend(text[start + count..].concat());
    Ok(out)
}

/// Undo a rejection, unless something has been written there since.
pub(crate) fn take_back(runner: &Runner, rejected: &Rejected) -> Result<()> {
    let root = &rejected.root;
    for file in &rejected.files {
        if print_of(Content::read(&root.join(&file.path))?.as_ref()) != file.after {
            bail!("{} has changed since, and is left as it is.", file.path.display());
        }
    }
    for file in &rejected.files {
        let path = root.join(&file.path);
        match &file.content {
            Some(content) => content.write(&path)?,
            None if file.after != 0 => fs::remove_file(&path)?,
            None => {}
        }
        let args = match &file.staged {
            Some(staged) => {
                let mut entry = OsString::from(format!("{staged},"));
                entry.push(name(&file.path));
                vec!["--add".into(), "--cacheinfo".into(), entry]
            }
            None => vec!["--force-remove".into(), "--".into(), name(&file.path)],
        };
        update_index(runner, root, args)?;
    }
    Ok(())
}

/// Stage the files as they are now. Returns how many were left alone, because
/// they are not as they were when they were looked at.
pub(crate) fn stage(runner: &Runner, root: &Path, files: &[File]) -> Result<usize> {
    let as_seen = |f: &&File| f.kind != Kind::Repository && check(root, f).is_ok();
    let good: Vec<&File> = files.iter().filter(as_seen).collect();
    let names: Vec<OsString> =
        good.iter().flat_map(|f| f.was.iter().chain([&f.path])).map(|p| name(p)).collect();
    for names in names.chunks(CHUNK) {
        let mut args: Vec<OsString> =
            ["--add", "--remove", "--replace", "--"].map(Into::into).into();
        args.extend(names.iter().cloned());
        update_index(runner, root, args)?;
    }
    Ok(files.len() - good.len())
}

// ---- what else there is to look at ----

/// The latest commits, the last one first.
pub(crate) fn commits(runner: &Runner, root: &Path) -> Result<Vec<Commit>> {
    let count = format!("--max-count={COMMITS}");
    // Unlike `log`, this has no settings that start a program.
    let out = runner.run(root, &["rev-list", &count, "--format=%s", "HEAD", "--"])?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    let mut commits = Vec::new();
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    while let (Some(id), Some(subject)) = (lines.next(), lines.next()) {
        let id = id.strip_prefix("commit ").context("git speaks in riddles")?.to_owned();
        commits.push(Commit { id, subject: subject.to_owned() });
    }
    Ok(commits)
}

/// All working trees of the repository, the main one first.
pub(crate) fn worktrees(runner: &Runner, root: &Path) -> Result<Vec<Worktree>> {
    let out = runner.run(root, &["worktree", "list", "--porcelain"])?.success()?;
    let mut trees = Vec::new();
    for block in String::from_utf8_lossy(&out).split("\n\n") {
        let field = |name: &str| {
            block.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' ').map(str::to_owned))
        };
        let Some(path) = field("worktree").map(PathBuf::from) else { continue };
        if block.lines().any(|l| l == "bare") || !path.is_dir() {
            continue;
        }
        let branch = match (field("branch"), field("HEAD")) {
            (Some(branch), _) => branch.trim_start_matches("refs/heads/").to_owned(),
            (None, Some(id)) => format!("({})", short(&id)),
            (None, None) => String::new(),
        };
        let changes = repo::status(runner, &path).ok().map(|s| s.entries.len());
        let commits = branch_start(runner, &path, &branch).ok().flatten().map(|s| s.since);
        trees.push(Worktree { path, branch, commits, changes });
    }
    Ok(trees)
}
