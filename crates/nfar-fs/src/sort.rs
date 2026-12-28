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

/// Text in which runs of digits compare as numbers: `file2` before `file10`.
#[derive(PartialEq, Eq)]
struct Natural(String);

impl Ord for Natural {
    fn cmp(&self, other: &Self) -> Ordering {
        let (mut a, mut b) = (self.0.as_bytes(), other.0.as_bytes());
        while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
            let order = if x.is_ascii_digit() && y.is_ascii_digit() {
                let (n, m) = (digits(&mut a), digits(&mut b));
                n.len().cmp(&m.len()).then_with(|| n.cmp(m))
            } else {
                (a, b) = (&a[1..], &b[1..]);
                x.cmp(&y)
            };
            if order.is_ne() {
                return order;
            }
        }
        // Equal but for leading zeros still needs an order.
        a.len().cmp(&b.len()).then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for Natural {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Take the leading run of digits off `text`, without its leading zeros.
fn digits<'a>(text: &mut &'a [u8]) -> &'a [u8] {
    let end = text.iter().position(|b| !b.is_ascii_digit()).unwrap_or(text.len());
    let (run, rest) = text.split_at(end);
    *text = rest;
    &run[run.iter().take_while(|&&b| b == b'0').count()..]
}

#[derive(PartialEq, Eq)]
struct Key {
    group: u8,
    reverse: bool,
    rest: (Primary, Natural, OsString),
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
        Key { group, reverse, rest: (primary, Natural(name), raw) }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_compare_by_value() {
        let order = [
            "",
            "a",
            "a.txt",
            "a01",
            "a1",
            "a1.txt",
            "a2",
            "a10",
            "a10b2",
            "a10b10",
            "a99999999999999999999998",
            "a99999999999999999999999",
            "ab",
            "v1.9.0",
            "v1.10.0",
        ];
        for (i, a) in order.iter().enumerate() {
            for (j, b) in order.iter().enumerate() {
                let (x, y) = (Natural((*a).into()), Natural((*b).into()));
                assert_eq!(x.cmp(&y), i.cmp(&j), "{a:?} and {b:?}");
            }
        }
    }
}
