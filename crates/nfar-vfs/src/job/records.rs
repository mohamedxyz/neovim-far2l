//! What this job has written, so that no other source writes over it unasked.
//! A target may take two names for one, by case or by the form of its Unicode,
//! so the spelling alone cannot tell; the target is asked.

use super::{Job, Side};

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

/// Whether two paths that are loosely alike are one place. They are not only
/// if, where their spellings part, the target lists both names.
fn one_place(side: &Side, a: &[u8], b: &[u8]) -> bool {
    let (a, b) = (names(side, a), names(side, b));
    if a.len() != b.len() {
        return true;
    }
    // A path from the root starts with an empty name.
    let mut folder = Vec::new();
    for (i, (&x, &y)) in a.iter().zip(&b).enumerate() {
        if x != y {
            let listed = side.files.list(&folder).unwrap_or_default();
            let is_listed = |name| listed.iter().any(|item| item.name == name);
            if is_listed(x) && is_listed(y) {
                return false;
            }
        }
        folder = if i == 0 && y.is_empty() { b"/".to_vec() } else { side.join(&folder, y) };
    }
    true
}

impl Job {
    /// Whether two paths, however spelled, are one place on `side`.
    pub(super) fn one_and_the_same(&self, side: &Side, a: &[u8], b: &[u8]) -> bool {
        loose(a) == loose(b) && one_place(side, a, b)
    }

    pub(super) fn record(&mut self, target: &[u8]) {
        self.written.entry(loose(target)).or_default().push(target.to_vec());
    }

    /// Whether this job wrote `target`, or a folder it is in.
    pub(super) fn wrote(&self, to: &Side, target: &[u8]) -> bool {
        let mut path = target;
        loop {
            let alike = self.written.get(&loose(path));
            if alike.is_some_and(|w| w.iter().any(|w| one_place(to, w, path))) {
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
