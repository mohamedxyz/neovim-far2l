use super::*;

#[test]
fn windows_names_come_back_from_their_bytes() {
    assert_eq!(wide_of("a\u{e9}\u{20ac}".as_bytes()), Some(vec![0x61, 0xe9, 0x20ac]));
    assert_eq!(wide_of("\u{1f600}".as_bytes()), Some(vec![0xd83d, 0xde00]));
    // A lone surrogate, which names may hold and UTF-8 may not.
    assert_eq!(wide_of(b"\xed\xa0\x80"), Some(vec![0xd800]));
    for bad in [&b"\xff"[..], b"\xc3", b"\xc3a", b"\xc0\xaf", b"\xf4\x90\x80\x80"] {
        assert_eq!(wide_of(bad), None, "{bad:?}");
    }
}

#[test]
fn a_temporary_name_keeps_the_ending_and_nothing_odd() {
    assert_eq!(temp_parts("notes.txt"), ("notes-".into(), ".txt".into()));
    assert_eq!(temp_parts("../a b\n.r s"), (".._a_b_-".into(), ".r_s".into()));
    assert_eq!(temp_parts(".bashrc"), (".bashrc-".into(), String::new()));
    assert_eq!(temp_parts(&"x".repeat(300)).0.len(), 41);
}

#[test]
fn dots_leave_paths_in_archives() {
    assert_eq!(tidy(b"a/b/../../c/./d".to_vec()), b"c/d");
    assert_eq!(tidy(b"../../x".to_vec()), b"x");
}

fn bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}

struct Broken;

impl Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("broken"))
    }
}

#[test]
fn writing_is_exclusive_and_leaves_no_halves() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("a");
    let mut content = io::Read::chain(&b"half"[..], Broken);
    assert!(Disk.write(&bytes(&path), &mut content, NewFile::default()).is_err());
    assert!(!path.exists());
    fs::write(&path, "mine").unwrap();
    let again = Disk.write(&bytes(&path), &mut &b"other"[..], NewFile::default());
    assert_eq!(again.unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

#[test]
fn rename_replaces_only_when_told() {
    let dir = tempfile::TempDir::new().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    fs::write(&a, "a").unwrap();
    fs::write(&b, "b").unwrap();
    let kept = Disk.rename(&bytes(&a), &bytes(&b), false);
    assert_eq!(kept.unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&b).unwrap(), b"b");
    Disk.rename(&bytes(&a), &bytes(&b), true).unwrap();
    assert_eq!(fs::read(&b).unwrap(), b"a");
    Disk.rename(&bytes(&b), &bytes(&a), false).unwrap();
    assert!(a.exists() && !b.exists());
}

#[cfg(unix)]
#[test]
fn saving_keeps_the_mode_and_goes_through_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::TempDir::new().unwrap();
    let (real, link, edited) =
        (dir.path().join("real"), dir.path().join("link"), dir.path().join("edited"));
    fs::write(&real, "old").unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o750)).unwrap();
    symlink("real", &link).unwrap();
    fs::write(&edited, "new").unwrap();
    store(&Disk, &edited, &bytes(&link), None, false).unwrap();
    assert!(link.is_symlink());
    assert_eq!(fs::read(&real).unwrap(), b"new");
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o7777, 0o750);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3, "no temporary stays");

    let folder = store(&Disk, &edited, &bytes(dir.path()), None, false);
    assert!(folder.is_err());

    let (copy, _) = fetch(&Disk, &bytes(&link), Path::new("x/my notes.md")).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"new");
    assert!(copy.to_str().unwrap().ends_with(".md"));
    assert_eq!(fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
}

#[cfg(unix)]
#[test]
fn a_listing_has_a_way_back_and_hides_dot_files() {
    let dir = tempfile::TempDir::new().unwrap();
    fs::write(dir.path().join(".dot"), "").unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    std::os::unix::fs::symlink("sub", dir.path().join("door")).unwrap();
    let mut shown = read_dir(&Disk, &bytes(dir.path()), false).unwrap();
    assert_eq!(shown[0].kind, FileKind::Parent);
    shown.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = shown.iter().map(|e| e.name.to_str().unwrap()).collect();
    assert_eq!(names, ["..", "door", "sub"]);
    let door = &shown[1];
    assert_eq!((door.kind, door.is_dir), (FileKind::Symlink, true));
    assert_eq!(door.link_target.as_deref(), Some(Path::new("sub")));
    assert_eq!(read_dir(&Disk, &bytes(dir.path()), true).unwrap().len(), 4);
}

#[test]
fn a_file_that_changed_since_it_was_read_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (far, edited) = (dir.path().join("far"), dir.path().join("edited"));
    fs::write(&far, "first").unwrap();
    fs::write(&edited, "mine").unwrap();
    let (_, seen) = fetch(&Disk, &bytes(&far), &far).unwrap();
    assert!(store(&Disk, &edited, &bytes(&far), seen, false).unwrap());

    fs::write(&far, "theirs, and longer").unwrap();
    assert!(!store(&Disk, &edited, &bytes(&far), seen, false).unwrap());
    assert_eq!(fs::read(&far).unwrap(), b"theirs, and longer");
    fs::remove_file(&far).unwrap();
    assert!(!store(&Disk, &edited, &bytes(&far), seen, false).unwrap());
    assert!(!far.exists());
}
