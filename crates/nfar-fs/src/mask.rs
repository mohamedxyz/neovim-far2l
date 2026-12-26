use std::ffi::OsStr;

/// Far-style mask list: `*.rs,*.toml|test*` (after `|` come exclusions).
pub fn matches_mask(name: &OsStr, mask: &str) -> bool {
    let name: Vec<char> = name.to_string_lossy().to_lowercase().chars().collect();
    let (include, exclude) = match mask.split_once('|') {
        Some((i, e)) => (i, Some(e)),
        None => (mask, None),
    };
    let patterns = |list: &'_ str| -> Vec<Vec<char>> {
        list.split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| {
                if p == "*.*" { "*".chars().collect() } else { p.to_lowercase().chars().collect() }
            })
            .collect()
    };
    let any = |list: &[Vec<char>]| list.iter().any(|p| glob(p, &name));
    let included = patterns(include);
    let excluded = exclude.map(patterns).unwrap_or_default();
    // A bare exclusion list (`|*.tmp`) means "everything but".
    let hit = if included.is_empty() { !excluded.is_empty() } else { any(&included) };
    hit && !any(&excluded)
}

/// Linear-space matcher that only ever backtracks to the latest `*`, so it is
/// O(pattern * name) at worst.
fn glob(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => {
                let Some((sp, sn)) = star else { return false };
                p = sp + 1;
                n = sn + 1;
                star = Some((sp, sn + 1));
            }
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}
