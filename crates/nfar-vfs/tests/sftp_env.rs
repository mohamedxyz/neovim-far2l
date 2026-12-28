//! `NFAR_SSH` puts a stand-in in the place of `ssh`. It is read from the
//! environment, so the test runs itself again with it set.

#![cfg(unix)]

use nfar_vfs::Vfs;
use std::process::Command;

#[test]
fn the_stand_in_named_in_the_environment_is_run() {
    if std::env::var_os("NFAR_SSH").is_some() {
        let error = format!("{:#}", Vfs::default().home("box").unwrap_err());
        assert!(error.contains("ssh: here I am"), "{error}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("stand-in");
    std::fs::write(&script, "echo 'here I am' >&2\n").unwrap();
    // Run by `sh` from a one-line wrapper, so no file is executed while open here.
    let wrapper = dir.path().join("ssh");
    let text = format!("#!/bin/sh\nexec sh '{}'\n", script.display());
    let written = Command::new("sh")
        .args(["-c", "printf %s \"$1\" > \"$0\" && chmod +x \"$0\""])
        .arg(&wrapper)
        .arg(text)
        .status()
        .unwrap();
    assert!(written.success());
    let again =
        Command::new(std::env::current_exe().unwrap()).env("NFAR_SSH", &wrapper).output().unwrap();
    assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stdout));
}
