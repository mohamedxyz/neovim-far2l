//! Trash is only ever tested through an injected function, so that running the
//! tests puts nothing in the real trash.

use super::*;

fn events(request: JobRequest, trasher: Trasher) -> Vec<JobEvent> {
    let (tx, rx) = mpsc::channel();
    start_with(request, tx, trasher);
    let mut seen = Vec::new();
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
        // Answer errors by skipping.
        if let JobEvent::Error { reply, .. } = &event {
            let _ = reply.send(ErrorReply::Skip);
        }
        seen.push(event);
    }
    seen
}

fn done(seen: &[JobEvent]) -> (bool, u64) {
    let count = seen.iter().filter(|e| matches!(e, JobEvent::Done { .. })).count();
    assert_eq!(count, 1, "{seen:?}");
    match seen.last() {
        Some(JobEvent::Done { cancelled, skipped, .. }) => (*cancelled, *skipped),
        _ => panic!("Done is not last: {seen:?}"),
    }
}

#[test]
fn trash_gets_each_path_and_reports_failures() {
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = got.clone();
    let paths = vec!["/t/a/".into(), "/t/bad".into(), "/t/x/..".into(), "/".into(), "/t/c".into()];
    let seen = events(
        JobRequest::Trash { paths },
        Box::new(move |p| {
            log.lock().unwrap().push(p.to_path_buf());
            if p.ends_with("bad") { Err(io::Error::other("no")) } else { Ok(()) }
        }),
    );
    let got = got.lock().unwrap();
    assert_eq!(*got, ["/t/a", "/t/bad", "/t/c"].map(PathBuf::from));
    assert_eq!(done(&seen), (false, 3));
}

#[test]
fn a_panic_still_ends_with_done() {
    let seen =
        events(JobRequest::Trash { paths: vec!["/t/a".into()] }, Box::new(|_| panic!("boom")));
    assert_eq!(done(&seen), (true, 0));
}

#[test]
fn protected_paths() {
    // Only the pure check: a job must never be pointed at the real root.
    for p in ["/", "//", "", ".", "..", "/a/.", "/a/..", "/a/../", "a/./", "/.."] {
        assert!(is_protected(Path::new(p)), "{p:?}");
    }
    for p in ["/a", "a/", "/a/.b", "/a/..b", "..."] {
        assert!(!is_protected(Path::new(p)), "{p:?}");
    }
    let t = tempfile::tempdir().unwrap();
    let link = t.path().join("root");
    std::os::unix::fs::symlink("/", &link).unwrap();
    // The link itself is fair game; with a slash it still means the link.
    assert!(!is_protected(&link));
    assert_eq!(without_slashes(format!("{}//", link.display()).into()), link);
}

#[test]
fn rename_names() {
    assert!(valid_name(b"a") && valid_name(b"..a") && valid_name(b"\xff"));
    for bad in [&b""[..], b".", b"..", b"a/b", b"/", b"a\0"] {
        assert!(!valid_name(bad));
    }
}
