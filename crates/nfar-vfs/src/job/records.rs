//! What this job has written, so that no other source writes over it unasked.
//! A target may take two names for one, by case or by the form of its Unicode,
//! so the spelling alone cannot tell; the target is asked.

use super::{Job, Side};
use std::collections::{HashMap, HashSet};

/// Alike for all spellings that any file system takes for one name: without
/// case, accents or anything else outside ASCII.
fn loose(path: &[u8]) -> String {
    let mut out = String::new();
    for c in String::from_utf8_lossy(path).to_lowercase().chars() {
        if c.is_ascii() {
            out.push(c);
        } else if ('\u{300}'..='\u{36f}').contains(&c) {
            // The letter before it is the other form of an accented one.
            out.pop();
        }
    }
    out
}

fn names<'a>(side: &Side, path: &'a [u8]) -> Vec<&'a [u8]> {
    let separator = |&b: &u8| b == b'/' || side.disk() && b == std::path::MAIN_SEPARATOR as u8;
    path.split(separator).collect()
}

/// The names in folders of the target's side, as last listed: listing one again
/// for every file written over would take for ever.
pub(super) type Listed = HashMap<Vec<u8>, HashSet<Vec<u8>>>;

/// Whether `folder` lists both names, which two spellings of one name never are.
fn lists_both(listed: &mut Listed, side: &Side, folder: &[u8], a: &[u8], b: &[u8]) -> bool {
    let both = |names: &HashSet<Vec<u8>>| names.contains(a) && names.contains(b);
    if listed.get(folder).is_some_and(both) {
        return true;
    }
    // One may have come since, so look again before taking them for one.
    let Ok(items) = side.files.list(folder) else { return false };
    let names = items.into_iter().map(|item| item.name).collect();
    let found = both(&names);
    listed.insert(folder.to_vec(), names);
    found
}

/// Whether two paths that are loosely alike are one place. They are not only
/// if, where their spellings part, the target lists both names.
fn one_place(listed: &mut Listed, side: &Side, a: &[u8], b: &[u8]) -> bool {
    let (a, b) = (names(side, a), names(side, b));
    if a.len() != b.len() {
        return true;
    }
    // A path from the root starts with an empty name.
    let mut folder = Vec::new();
    for (i, (&x, &y)) in a.iter().zip(&b).enumerate() {
        if x != y && lists_both(listed, side, &folder, x, y) {
            return false;
        }
        folder = if i == 0 && y.is_empty() { b"/".to_vec() } else { side.join(&folder, y) };
    }
    true
}

impl Job {
    /// Whether two paths, however spelled, are one place on `side`.
    pub(super) fn one_and_the_same(&self, side: &Side, a: &[u8], b: &[u8]) -> bool {
        loose(a) == loose(b) && one_place(&mut Listed::new(), side, a, b)
    }

    /// Note that `target` was written. `new` says that nothing was there under
    /// any spelling, and that this job takes nothing away which could have been.
    pub(super) fn record(&mut self, to: &Side, target: &[u8], new: bool) {
        // Then it is listed now, without asking.
        if new && let Some(names) = self.listed.get_mut(to.parent(target)) {
            names.insert(to.name(target).to_vec());
        }
        self.written.entry(loose(target)).or_default().push(target.to_vec());
    }

    /// Whether this job wrote `target`, or a folder it is in.
    pub(super) fn wrote(&mut self, to: &Side, target: &[u8]) -> bool {
        let mut path = target;
        loop {
            if let Some(alike) = self.written.get(&loose(path))
                && alike.iter().any(|w| one_place(&mut self.listed, to, w, path))
            {
                return true;
            }
            let above = to.parent(path);
            if above.is_empty() || above.len() == path.len() {
                return false;
            }
            path = above;
        }
    }
}
