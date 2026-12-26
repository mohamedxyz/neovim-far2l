use super::*;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;

pub const KILLS: [i32; 2] = [libc::SIGKILL, libc::SIGTERM];

pub fn kill(pid: u32, signal: i32) {
    unsafe { libc::kill(pid as libc::pid_t, signal) };
}

pub fn gone(pid: u32) -> bool {
    // A zombie would still accept signal 0.
    unsafe { libc::kill(pid as libc::pid_t, 0) == -1 }
}

pub fn odd_names() -> Vec<OsString> {
    let mut names = ["-x", "+q", "a b", "new\nline", "%#$HOME", "-"].map(OsString::from).to_vec();
    // macOS rejects names that are not valid UTF-8.
    if cfg!(target_os = "linux") {
        names.push(OsString::from_vec(b"bad\xff\xfe".to_vec()));
    }
    names
}

#[test]
fn old_and_broken_programs() {
    let s = Sandbox::new();
    // A reply sent before the request would be dropped, so read first.
    // Response 1: [channel, {version: {major: 0, minor: 8, patch: 0}}]
    let reply = "\\224\\001\\001\\300\\222\\001\\201\\247version\\203\
                 \\245major\\000\\245minor\\010\\245patch\\000";
    let script = |name: &str, body: String| {
        let path = s.root().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let old = script("old", format!("head -c1 >/dev/null; printf '{reply}'; exec sleep 5"));
    // Another thread's fork can briefly hold the script open for writing.
    let error = wait("the script to run", || {
        Some(spawn_error(&s, &old)).filter(|e| !e.contains("cannot start"))
    });
    assert_eq!(error, "Neovim 0.9.5 or newer is needed, found 0.8.0");

    let broken = script("broken", "echo kaboom >&2; exit 3".into());
    let error = wait("the script to run", || {
        Some(spawn_error(&s, &broken)).filter(|e| !e.contains("cannot start"))
    });
    assert!(error.contains("did not answer") && error.contains("kaboom"), "{error}");
}
