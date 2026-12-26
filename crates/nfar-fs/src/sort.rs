use nfar_core::{FileEntry, SortMode};
use std::cmp::{Ordering, Reverse};
use std::ffi::OsString;
use std::time::SystemTime;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Primary {
    Same,
    Extension(String),
    Modified(Reverse<Option<SystemTime>>),
    Size(Reverse<u64>),
    Position(usize),
}

#[derive(PartialEq, Eq)]
struct Key {
    group: u8,
    reverse: bool,
    rest: (Primary, String, OsString),
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.group.cmp(&other.group).then_with(|| {
            let order = self.rest.cmp(&other.rest);
            if self.reverse { order.reverse() } else { order }
        })
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `..` first, then directories, then files. `reverse` flips within each group.
pub fn sort(entries: &mut [FileEntry], mode: SortMode, reverse: bool) {
    let mut position = 0;
    entries.sort_by_cached_key(|e| {
        position += 1;
        let group = if e.is_parent() {
            0
        } else if e.is_dir {
            1
        } else {
            2
        };
        let folded = || e.name.to_string_lossy().to_lowercase();
        let (primary, name, raw) = match mode {
            SortMode::Unsorted => (Primary::Position(position), String::new(), OsString::new()),
            _ => {
                let name = folded();
                let primary = match mode {
                    // A leading dot marks a hidden file, not an extension.
                    SortMode::Extension => Primary::Extension(
                        name.rfind('.')
                            .filter(|&i| i > 0)
                            .map_or_else(String::new, |i| name[i + 1..].to_owned()),
                    ),
                    SortMode::Modified => Primary::Modified(Reverse(e.modified)),
                    SortMode::Size => Primary::Size(Reverse(e.size)),
                    _ => Primary::Same,
                };
                (primary, name, e.name.clone())
            }
        };
        Key { group, reverse, rest: (primary, name, raw) }
    });
}
