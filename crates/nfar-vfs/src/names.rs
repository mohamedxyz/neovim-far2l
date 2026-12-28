//! Names from elsewhere that a Windows path would take apart. `a\b` there is
//! one name, but `\` separates folders here, and `c:x` joined to a path
//! replaces it: acting on either would act on another file. They are listed
//! with stand-ins, and whatever is asked for by such a name is refused.

use std::ffi::{OsStr, OsString};

pub const REFUSED: &str =
    "Windows cannot name this file, for its \\ or its : sign. Rename it where it is.";

/// From the private use area, as other programs do for Windows.
const BACKSLASH: char = '\u{f05c}';
const COLON: char = '\u{f03a}';

/// Put stand-ins for what would not stay one name in a path.
pub fn guard(name: &mut OsString) {
    let Some(text) = name.to_str() else { return };
    let drive = text.as_bytes().get(1) == Some(&b':') && text.as_bytes()[0].is_ascii_alphabetic();
    if !drive && !text.contains('\\') {
        return;
    }
    let mut safe = text.replace('\\', BACKSLASH.encode_utf8(&mut [0; 4]));
    if drive {
        safe.replace_range(1..2, COLON.encode_utf8(&mut [0; 4]));
    }
    *name = safe.into();
}

/// Whether a name, or a path, holds a stand-in.
pub fn is_guarded(path: &OsStr) -> bool {
    path.to_string_lossy().contains([BACKSLASH, COLON])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn names_that_a_windows_path_would_split_get_stand_ins() {
        for (name, safe) in [
            ("a\\b", "a\u{f05c}b"),
            ("..\\..\\x", "..\u{f05c}..\u{f05c}x"),
            ("c:x", "c\u{f03a}x"),
            ("c:\\x", "c\u{f03a}\u{f05c}x"),
        ] {
            let mut guarded = OsString::from(name);
            guard(&mut guarded);
            assert_eq!(guarded, safe);
            assert!(is_guarded(Path::new("dir").join(&guarded).as_os_str()));
        }
        // These stay one name, and keep it.
        for name in ["12:30.log", "ab: c", ":x", "plain"] {
            let mut kept = OsString::from(name);
            guard(&mut kept);
            assert_eq!(kept, name);
            assert!(!is_guarded(&kept));
        }
    }
}
