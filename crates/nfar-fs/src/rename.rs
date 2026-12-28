//! Renaming many entries of one folder at once.

use crate::{sys, watch};
use anyhow::{Context, Result, bail, ensure};
use nfar_core::text::display_name;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

/// Old name, new name.
pub type Renames = Vec<(OsString, OsString)>;

/// How many problems are spelled out before the rest are only counted.
const SHOWN: usize = 10;

/// Compare names before and after editing, line by line. Only what changed is
/// returned. Errors say what is wrong in words for the user: a different number
/// of lines, an empty name, a separator or other impossible name, two equal
/// names, or a name that something else in the folder already has.
pub fn plan_renames(dir: &Path, before: &[OsString], after: &[OsString]) -> Result<Renames> {
    ensure!(
        before.len() == after.len(),
        "there are {} lines for {} names\nkeep one line for each name, in the same order",
        after.len(),
        before.len()
    );
    let changed: Vec<usize> = (0..before.len()).filter(|&i| before[i] != after[i]).collect();
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let present = names_in(dir).with_context(|| format!("cannot read {}", dir.display()))?;
    // By line, so that they are told in the order they are found on screen.
    let mut problems = Vec::new();
    for &i in &changed {
        if let Some(why) = impossible(&after[i]) {
            problems.push((i, format!("line {}: {why}", i + 1)));
        }
        if !present.contains(&before[i]) {
            problems.push((i, format!("“{}” is no longer there", show(&before[i]))));
        }
    }
    problems.extend(twice(before, after));
    problems.extend(taken(before, after, &changed, &present));
    if !problems.is_empty() {
        problems.sort_by_key(|p| p.0);
        bail!(list(problems));
    }
    Ok(changed.into_iter().map(|i| (before[i].clone(), after[i].clone())).collect())
}

/// All or nothing: on failure what was already renamed gets its old name back.
/// Swaps and chains (a to b, b to a) work. Never replaces anything.
pub fn rename_many(dir: &Path, renames: &Renames) -> Result<()> {
    for (old, new) in renames {
        ensure!(
            Path::new(old).file_name() == Some(old) && sys::valid_name(new.as_encoded_bytes()),
            "cannot rename “{}” to “{}”: names can only change within the folder",
            show(old),
            show(new)
        );
    }
    let real = sys::absolute(dir);
    // Where a watched folder cannot be renamed, stop watching for the moment.
    let _released = watch::release_under(&real);
    Batch::new(&real, renames, sys::rename_noreplace).run()
}

fn show(name: &OsStr) -> String {
    display_name(name)
}

fn names_in(dir: &Path) -> io::Result<HashSet<OsString>> {
    fs::read_dir(sys::absolute(dir))?.map(|e| e.map(|e| e.file_name())).collect()
}

fn folded(name: &OsStr) -> OsString {
    name.to_string_lossy().to_lowercase().into()
}

/// What two names share if the folder would take them for one.
fn key(name: &OsStr) -> OsString {
    if sys::CASE_COLLISION_GUARD { folded(name) } else { name.to_owned() }
}

fn impossible(name: &OsStr) -> Option<String> {
    let bytes = name.as_encoded_bytes();
    if sys::valid_name(bytes) {
        None
    } else if bytes.is_empty() {
        Some("the name is empty".into())
    } else if bytes.iter().any(|&b| std::path::is_separator(b.into())) {
        Some(format!("“{}” would move it to another folder", show(name)))
    } else {
        Some(format!("“{}” cannot be a file name", show(name)))
    }
}

/// Names that two lines end up with, at least one of them by a change.
fn twice(before: &[OsString], after: &[OsString]) -> Vec<(usize, String)> {
    let mut lines: HashMap<OsString, Vec<usize>> = HashMap::new();
    for (i, name) in after.iter().enumerate() {
        lines.entry(key(name)).or_default().push(i);
    }
    lines
        .into_values()
        .filter(|at| at.len() > 1 && at.iter().any(|&i| before[i] != after[i]))
        .map(|at| {
            let (first, second) = (at[0], at[1]);
            let name = show(&after[second]);
            let message =
                format!("lines {} and {} give the same name “{name}”", first + 1, second + 1);
            (first, message)
        })
        .collect()
}

/// New names that something not being listed already has.
fn taken(
    before: &[OsString],
    after: &[OsString],
    changed: &[usize],
    present: &HashSet<OsString>,
) -> Vec<(usize, String)> {
    let listed: HashSet<&OsString> = before.iter().collect();
    let others: HashMap<OsString, &OsString> =
        present.iter().filter(|n| !listed.contains(n)).map(|n| (key(n), n)).collect();
    changed
        .iter()
        .filter_map(|&i| {
            let other = others.get(&key(&after[i]))?;
            Some((i, format!("line {}: “{}” is already in this folder", i + 1, show(other))))
        })
        .collect()
}

fn list(problems: Vec<(usize, String)>) -> String {
    let more = problems.len().saturating_sub(SHOWN);
    let mut lines: Vec<String> = problems.into_iter().take(SHOWN).map(|p| p.1).collect();
    if more > 0 {
        lines.push(format!("and {more} more problems"));
    }
    lines.join("\n")
}

/// Renames under way. A rename waits while its new name is some other entry's
/// old one; when only circles are left, one steps aside to a temporary name.
struct Batch<'a, R> {
    dir: &'a Path,
    renames: &'a Renames,
    rename: R,
    /// What each entry is called right now.
    at: Vec<OsString>,
    /// Every step taken, to take back in reverse.
    steps: Vec<(usize, OsString, OsString)>,
    temps: u64,
}

impl<'a, R: FnMut(&Path, &Path) -> io::Result<()>> Batch<'a, R> {
    fn new(dir: &'a Path, renames: &'a Renames, rename: R) -> Self {
        let at = renames.iter().map(|r| r.0.clone()).collect();
        Batch { dir, renames, rename, at, steps: Vec::new(), temps: 0 }
    }

    fn run(mut self) -> Result<()> {
        let Err((i, error)) = self.forward() else {
            return Ok(());
        };
        let (old, new) = &self.renames[i];
        let what = format!("cannot rename “{}” to “{}”: {error}", show(old), show(new));
        let why = self.back();
        let left: Vec<(usize, String)> = (0..self.renames.len())
            .filter(|&i| self.at[i] != self.renames[i].0)
            .map(|i| {
                let (old, now) = (show(&self.renames[i].0), show(&self.at[i]));
                (i, format!("“{old}” is now called “{now}”"))
            })
            .collect();
        match why {
            // Every one is named: a cut list would leave files to be hunted for.
            Some(why) => {
                let left: Vec<String> = left.into_iter().map(|l| l.1).collect();
                bail!("{what}\nnot everything could be put back: {why}\n{}", left.join("\n"))
            }
            None => bail!("{what}\nnothing was renamed"),
        }
    }

    /// On failure, which rename it was.
    fn forward(&mut self) -> Result<(), (usize, io::Error)> {
        // Folded even where case matters: a needless temporary name does no
        // harm, and a case-only rename needs one where case does not matter.
        let mut holders: HashMap<OsString, usize> = HashMap::new();
        for (old, _) in self.renames {
            *holders.entry(folded(old)).or_default() += 1;
        }
        let mut waiting: HashMap<OsString, Vec<usize>> = HashMap::new();
        let mut ready = Vec::new();
        for (i, (_, new)) in self.renames.iter().enumerate() {
            let wanted = folded(new);
            if holders.contains_key(&wanted) {
                waiting.entry(wanted).or_default().push(i);
            } else {
                ready.push(i);
            }
        }
        let mut aside = 0;
        loop {
            // An entry leaves its old name once, which may let others move.
            let leaving = match ready.pop() {
                Some(i) => {
                    let still_there = self.at[i] == self.renames[i].0;
                    self.step(i, self.renames[i].1.clone()).map_err(|e| (i, e))?;
                    still_there.then_some(i)
                }
                None if waiting.is_empty() => return Ok(()),
                None => {
                    // Only those still under their old name hold anything up.
                    while self.at[aside] != self.renames[aside].0 {
                        aside += 1;
                    }
                    self.step_aside(aside).map_err(|e| (aside, e))?;
                    Some(aside)
                }
            };
            let Some(i) = leaving else { continue };
            let freed = folded(&self.renames[i].0);
            if let Some(count) = holders.get_mut(&freed) {
                *count -= 1;
                if *count == 0 {
                    ready.extend(waiting.remove(&freed).unwrap_or_default());
                }
            }
        }
    }

    fn step(&mut self, i: usize, to: OsString) -> io::Result<()> {
        (self.rename)(&self.dir.join(&self.at[i]), &self.dir.join(&to))?;
        let from = std::mem::replace(&mut self.at[i], to.clone());
        self.steps.push((i, from, to));
        Ok(())
    }

    fn step_aside(&mut self, i: usize) -> io::Result<()> {
        loop {
            self.temps += 1;
            let temp = OsString::from(format!(".nfar-{}-{}.tmp", std::process::id(), self.temps));
            if self.renames.iter().any(|r| r.1 == temp) {
                continue;
            }
            match self.step(i, temp) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                other => return other,
            }
        }
    }

    /// Undo every step, newest first. Says why if one could not be.
    fn back(&mut self) -> Option<io::Error> {
        let mut why = None;
        for (i, from, to) in std::mem::take(&mut self.steps).into_iter().rev() {
            // An earlier failure has left this one somewhere else.
            if self.at[i] != to {
                continue;
            }
            match (self.rename)(&self.dir.join(&to), &self.dir.join(&from)) {
                Ok(()) => self.at[i] = from,
                Err(e) => why = why.or(Some(e)),
            }
        }
        why
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    /// A folder with a file for each name, holding that name.
    fn folder(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in files {
            fs::write(dir.path().join(name), name).unwrap();
        }
        dir
    }

    /// Every name with what is in it, sorted.
    fn contents(dir: &Path) -> Vec<(String, String)> {
        let mut all: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let text = fs::read_to_string(e.path()).unwrap();
                (e.file_name().into_string().unwrap(), text)
            })
            .collect();
        all.sort();
        all
    }

    fn renames(pairs: &[(&str, &str)]) -> Renames {
        pairs.iter().map(|&(a, b)| (a.into(), b.into())).collect()
    }

    /// Rename with the steps numbered in `fail` refused.
    fn failing(dir: &Path, pairs: &[(&str, &str)], fail: &[usize]) -> Result<()> {
        let mut step = 0;
        let renames = renames(pairs);
        let batch = Batch::new(dir, &renames, |from, to| {
            step += 1;
            if fail.contains(&step) {
                return Err(io::Error::other("refused"));
            }
            sys::rename_noreplace(from, to)
        });
        batch.run()
    }

    /// A swap and a chain: five steps, one through a temporary name.
    const TANGLE: [(&str, &str); 4] = [("a", "b"), ("b", "a"), ("c", "d"), ("e", "c")];

    #[test]
    fn a_failure_in_the_middle_undoes_it_all() {
        for step in 1..=5 {
            let dir = folder(&["a", "b", "c", "e"]);
            let before = contents(dir.path());
            let message = failing(dir.path(), &TANGLE, &[step]).unwrap_err().to_string();
            assert!(message.ends_with("refused\nnothing was renamed"), "{message}");
            assert_eq!(contents(dir.path()), before, "failing step {step}");
        }
    }

    #[test]
    fn a_failed_undo_says_what_is_called_what() {
        for first in 1..=5 {
            for second in first + 1..first + 6 {
                let dir = folder(&["a", "b", "c", "e"]);
                let message = failing(dir.path(), &TANGLE, &[first, second]).unwrap_err();
                let message = message.to_string();
                let now = contents(dir.path());
                assert_eq!(now.len(), 4, "nothing is lost");
                let mut moved = 0;
                for (name, old) in &now {
                    if name != old {
                        moved += 1;
                        let line = format!("“{old}” is now called “{name}”");
                        assert!(message.contains(&line), "{line} not in {message}");
                    }
                }
                assert_eq!(message.matches("is now called").count(), moved, "{message}");
                assert_eq!(moved == 0, message.ends_with("nothing was renamed"), "{message}");
            }
        }
    }

    #[test]
    fn a_temporary_name_in_use_is_passed_over() {
        let dir = folder(&["a", "b"]);
        let squatter = format!(".nfar-{}-1.tmp", std::process::id());
        fs::write(dir.path().join(&squatter), "theirs").unwrap();
        rename_many(dir.path(), &renames(&[("a", "b"), ("b", "a")])).unwrap();
        let now = contents(dir.path());
        assert_eq!(now, pairs(&[(&squatter, "theirs"), ("a", "b"), ("b", "a")]));
    }

    #[test]
    fn only_names_within_the_folder() {
        let dir = folder(&["a"]);
        for (old, new) in [("a", "../b"), ("a", ""), ("a", ".."), ("../a", "b"), ("a/", "b")] {
            assert!(rename_many(dir.path(), &renames(&[(old, new)])).is_err(), "{old} {new}");
        }
        assert_eq!(contents(dir.path()), pairs(&[("a", "a")]));
    }

    fn refusal(files: &[&str], before: &[&str], after: &[&str]) -> String {
        let dir = folder(files);
        plan_renames(dir.path(), &names(before), &names(after)).unwrap_err().to_string()
    }

    #[test]
    fn problems_are_told_in_words() {
        assert_eq!(
            refusal(&["a", "b"], &["a", "b"], &["x"]),
            "there are 1 lines for 2 names\nkeep one line for each name, in the same order"
        );
        assert_eq!(
            refusal(&["a", "b", "c", "z"], &["a", "b", "c", "gone"], &["", "z", "..", "g"]),
            "line 1: the name is empty\n\
             line 2: “z” is already in this folder\n\
             line 3: “..” cannot be a file name\n\
             “gone” is no longer there"
        );
        assert_eq!(
            refusal(&["a"], &["a"], &["x/y"]),
            "line 1: “x/y” would move it to another folder"
        );
        // A name kept by another line is one problem, not two.
        assert_eq!(
            refusal(&["a", "b"], &["a", "b"], &["b", "b"]),
            "lines 1 and 2 give the same name “b”"
        );
        let many: Vec<String> = (0..15).map(|i| format!("f{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let message = refusal(&many, &many, &[""; 15]);
        assert!(message.ends_with("\nand 6 more problems"), "{message}");
    }

    #[test]
    fn only_changes_are_planned() {
        let dir = folder(&["a", "b", "c"]);
        let before = names(&["a", "b", "c"]);
        assert!(plan_renames(dir.path(), &before, &before).unwrap().is_empty());
        let plan = plan_renames(dir.path(), &before, &names(&["b", "a", "c"])).unwrap();
        assert_eq!(plan, renames(&[("a", "b"), ("b", "a")]));
    }

    /// Plan and carry out, as the app does.
    fn apply(files: &[&str], after: &[&str]) -> Vec<(String, String)> {
        let dir = folder(files);
        let plan = plan_renames(dir.path(), &names(files), &names(after)).unwrap();
        rename_many(dir.path(), &plan).unwrap();
        contents(dir.path())
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|&(a, b)| (a.into(), b.into())).collect()
    }

    #[test]
    fn swaps_cycles_chains_and_case() {
        assert_eq!(apply(&["a", "b"], &["b", "a"]), pairs(&[("a", "b"), ("b", "a")]));
        assert_eq!(
            apply(&["a", "b", "c"], &["b", "c", "a"]),
            pairs(&[("a", "c"), ("b", "a"), ("c", "b")])
        );
        assert_eq!(
            apply(&["a", "b", "c"], &["b", "c", "d"]),
            pairs(&[("b", "a"), ("c", "b"), ("d", "c")])
        );
        assert_eq!(apply(&["name", "x"], &["Name", "x"]), pairs(&[("Name", "name"), ("x", "x")]));
    }

    #[test]
    fn folders_and_links_are_renamed_themselves() {
        let dir = folder(&["file"]);
        let path = |name: &str| dir.path().join(name);
        fs::create_dir(path("sub")).unwrap();
        fs::write(path("sub/inside"), "").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("file", path("link")).unwrap();
            std::os::unix::fs::symlink(dir.path(), path("here")).unwrap();
            // The folder itself is reached through a link too.
            rename_many(&path("here"), &renames(&[("link", "pointer")])).unwrap();
            assert_eq!(fs::read_link(path("pointer")).unwrap(), Path::new("file"));
        }
        rename_many(dir.path(), &renames(&[("sub", "moved")])).unwrap();
        assert!(path("moved/inside").is_file() && !path("sub").exists());
    }

    #[test]
    fn nothing_is_replaced() {
        // Appeared after the plan was made.
        let dir = folder(&["a", "b", "new"]);
        let plan = renames(&[("a", "x"), ("b", "new")]);
        let message = rename_many(dir.path(), &plan).unwrap_err().to_string();
        assert!(message.starts_with("cannot rename “b” to “new”: "), "{message}");
        assert_eq!(contents(dir.path()), pairs(&[("a", "a"), ("b", "b"), ("new", "new")]));
    }

    #[test]
    fn a_name_the_system_refuses_is_rolled_back() {
        let dir = folder(&["a", "b"]);
        let long = "n".repeat(300);
        let plan = renames(&[("b", "c"), ("a", &long)]);
        let message = rename_many(dir.path(), &plan).unwrap_err().to_string();
        assert!(message.ends_with("nothing was renamed"), "{message}");
        assert_eq!(contents(dir.path()), pairs(&[("a", "a"), ("b", "b")]));
    }

    // macOS refuses such names.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn names_that_are_not_utf8() {
        use std::os::unix::ffi::OsStringExt;
        let dir = folder(&[]);
        let [a, b] = [0xff, 0xfe].map(|n| OsString::from_vec(vec![n]));
        fs::write(dir.path().join(&a), "a").unwrap();
        fs::write(dir.path().join(&b), "b").unwrap();
        let before = [a.clone(), b.clone()];
        let plan = plan_renames(dir.path(), &before, &[b.clone(), a.clone()]).unwrap();
        rename_many(dir.path(), &plan).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(&a)).unwrap(), "b");
        assert_eq!(fs::read_to_string(dir.path().join(&b)).unwrap(), "a");
    }

    #[test]
    fn five_thousand_at_once() {
        // A chain through them all, ending in a new name.
        let old: Vec<String> = (0..5000).map(|i| format!("f{i}")).collect();
        let new: Vec<String> = (1..=5000).map(|i| format!("f{i}")).collect();
        let old: Vec<&str> = old.iter().map(String::as_str).collect();
        let new: Vec<&str> = new.iter().map(String::as_str).collect();
        let dir = folder(&old);
        let start = std::time::Instant::now();
        let plan = plan_renames(dir.path(), &names(&old), &names(&new)).unwrap();
        rename_many(dir.path(), &plan).unwrap();
        println!("5000 renames in {:?}", start.elapsed());
        assert_eq!(fs::read_to_string(dir.path().join("f5000")).unwrap(), "f4999");
        assert_eq!(fs::read_to_string(dir.path().join("f1")).unwrap(), "f0");
        assert!(!dir.path().join("f0").exists());
    }
}
