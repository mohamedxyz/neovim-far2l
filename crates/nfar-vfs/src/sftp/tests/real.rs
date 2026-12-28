//! With OpenSSH's `sftp-server`, which needs no network.

use super::*;
use crate::files::{ItemKind, NewFile};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn server_program() -> Option<PathBuf> {
    let found = [
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/libexec/sftp-server",
        "/usr/lib/ssh/sftp-server",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file());
    let required = cfg!(target_os = "linux") && std::env::var_os("GITHUB_ACTIONS").is_some();
    assert!(found.is_some() || !required, "sftp-server is not installed");
    found
}

/// A stand-in for `ssh` that does `script`. Written by another process: a file
/// that any thread of ours still has open for writing cannot be run.
fn stand_in(folder: &Path, script: &str) -> PathBuf {
    let program = folder.join("ssh");
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod +x \"$0\""])
        .arg(&program)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let text = format!("#!/bin/sh\n{script}\n");
    writer.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(writer.wait().unwrap().success());
    program
}

fn machines(program: PathBuf) -> Machines {
    Machines { program: Some(program), ..Machines::default() }
}

/// A temporary folder, served by the real server from its `home`.
struct Server {
    _dir: tempfile::TempDir,
    root: PathBuf,
    machines: Machines,
}

impl Server {
    /// `None` where there is no server to run.
    fn new() -> Option<Server> {
        let server = server_program()?;
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("home")).unwrap();
        let script = format!(
            "printf '%s\\n' \"$@\" >> '{0}/args'\necho $$ >> '{0}/pids'\n\
             cd '{0}/home' && exec '{1}'",
            root.display(),
            server.display()
        );
        let program = stand_in(&root, &script);
        Some(Server { _dir: dir, root, machines: machines(program) })
    }

    fn files(&self) -> Arc<dyn Files> {
        self.machines.connect("me@box:2200").unwrap()
    }

    fn remote(&self) -> remote::Remote {
        remote::Remote(self.machines.connection("me@box:2200").unwrap())
    }

    fn local(&self, name: &str) -> PathBuf {
        self.root.join("home").join(name)
    }

    fn path(&self, name: impl AsRef<OsStr>) -> Vec<u8> {
        self.root.join("home").join(name.as_ref()).into_os_string().into_encoded_bytes()
    }

    fn lines(&self, file: &str) -> Vec<String> {
        fs::read_to_string(self.root.join(file)).unwrap().lines().map(String::from).collect()
    }
}

fn read_all(files: &dyn Files, path: &[u8]) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    files.read(path)?.read_to_end(&mut content)?;
    Ok(content)
}

fn write(files: &dyn Files, path: &[u8], mut content: &[u8]) -> io::Result<()> {
    files.write(path, &mut content, NewFile::default())
}

/// Bytes that don't repeat at any size a request might have.
fn noise(length: usize) -> Vec<u8> {
    (0..length).map(|i| ((i * 31 + i / 4096) % 251) as u8).collect()
}

#[test]
fn home_and_the_way_ssh_is_asked() {
    let Some(server) = Server::new() else { return };
    let home = server.machines.home("me@box:2200").unwrap();
    let expected = Place::Machine {
        target: "me@box:2200".into(),
        path: server.root.join("home").into_os_string().into_encoded_bytes(),
    };
    assert_eq!(Place::of(&home), expected);
    let args = server.lines("args").join(" ");
    assert!(args.starts_with("-s -e none -o BatchMode=yes "), "{args}");
    for option in ["ForwardAgent=no", "ClearAllForwardings=yes", "PermitLocalCommand=no"] {
        assert!(args.contains(option), "{option}");
    }
    assert!(!args.contains("StrictHostKeyChecking"));
    assert!(args.ends_with("-p 2200 -- me@box sftp"), "{args}");
}

#[test]
fn listing_shows_each_kind() {
    let Some(server) = Server::new() else { return };
    fs::create_dir(server.local("folder")).unwrap();
    fs::write(server.local("file"), "12345").unwrap();
    fs::set_permissions(server.local("file"), fs::Permissions::from_mode(0o640)).unwrap();
    symlink("folder", server.local("to folder")).unwrap();
    symlink("file", server.local("to file")).unwrap();
    symlink("nowhere", server.local("broken")).unwrap();
    let made = Command::new("mkfifo").arg(server.local("pipe")).status().unwrap();
    assert!(made.success());

    let files = server.files();
    let mut items = files.list(&server.path("")).unwrap();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    let kinds: Vec<_> = items.iter().map(|i| (i.name.as_slice(), i.kind)).collect();
    let link = |to_folder| ItemKind::Link { to_folder };
    assert_eq!(
        kinds,
        [
            (&b"broken"[..], link(false)),
            (b"file", ItemKind::File),
            (b"folder", ItemKind::Folder),
            (b"pipe", ItemKind::Other),
            (b"to file", link(false)),
            (b"to folder", link(true)),
        ]
    );
    let local = fs::metadata(server.local("file")).unwrap();
    let file = &items[1];
    assert_eq!((file.size, file.mode), (5, Some(0o640)));
    let seconds = |t: SystemTime| t.duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert_eq!(file.modified.map(seconds), Some(local.mtime() as u64));
    let id = Command::new("id").arg("-un").output().unwrap().stdout;
    assert_eq!(file.owner.as_bytes(), id.trim_ascii_end());
    assert!(!file.group.is_empty());

    let stat = files.stat(&server.path("to folder")).unwrap();
    assert_eq!((stat.name.as_slice(), stat.kind), (&b"to folder"[..], link(true)));
    assert_eq!(stat.owner, local.uid().to_string());
    assert_eq!(files.stat(b"/").unwrap().kind, ItemKind::Folder);
    let missing = files.stat(&server.path("missing")).unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
    let not_a_folder = files.list(&server.path("file")).unwrap_err();
    assert!(not_a_folder.to_string().starts_with("the server said"), "{not_a_folder}");
}

#[test]
fn names_that_are_not_text() {
    // Mac disks take only names that are.
    if cfg!(target_os = "macos") {
        return;
    }
    let Some(server) = Server::new() else { return };
    let name = OsStr::from_bytes(b"\xff\xfe new\nline");
    let files = server.files();
    write(&*files, &server.path(name), b"odd").unwrap();
    assert_eq!(fs::read(server.root.join("home").join(name)).unwrap(), b"odd");
    assert_eq!(files.list(&server.path("")).unwrap()[0].name, name.as_bytes());
    assert_eq!(read_all(&*files, &server.path(name)).unwrap(), b"odd");
}

#[test]
fn a_folder_of_thousands() {
    let Some(server) = Server::new() else { return };
    fs::create_dir(server.local("target")).unwrap();
    for i in 0..8000 {
        fs::write(server.local(&format!("file{i}")), "").unwrap();
    }
    for i in 0..2000 {
        symlink("target", server.local(&format!("link{i}"))).unwrap();
    }
    let files = server.files();
    let start = Instant::now();
    let items = files.list(&server.path("")).unwrap();
    assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
    assert_eq!(items.len(), 10_001);
    let followed = items.iter().filter(|i| i.kind == ItemKind::Link { to_folder: true });
    assert_eq!(followed.count(), 2000);
}

#[test]
fn files_go_both_ways() {
    let Some(server) = Server::new() else { return };
    let files = server.files();
    for length in [0, 1, 32 * 1024, 32 * 1024 + 1, 5 << 20] {
        let content = noise(length);
        let path = server.path(format!("{length}"));
        write(&*files, &path, &content).unwrap();
        assert!(fs::read(server.local(&length.to_string())).unwrap() == content, "{length}");
        assert!(read_all(&*files, &path).unwrap() == content, "{length}");
    }
    let folder = read_all(&*files, &server.path("")).unwrap_err();
    assert_eq!(folder.kind(), ErrorKind::Other);
    let missing = read_all(&*files, &server.path("missing")).unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
}

#[test]
fn a_new_file_gets_its_mode_and_time() {
    let Some(server) = Server::new() else { return };
    let files = server.files();
    let then = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for (name, mode) in [("locked", 0o400), ("shared", 0o666), ("run", 0o755)] {
        let new = NewFile { mode: Some(mode), modified: Some(then) };
        files.write(&server.path(name), &mut &b"x"[..], new).unwrap();
        let local = fs::metadata(server.local(name)).unwrap();
        assert_eq!((local.mode() & 0o7777, local.mtime()), (mode, 1_000_000_000), "{name}");
    }
}

#[test]
fn writing_never_replaces_and_leaves_no_halves() {
    let Some(server) = Server::new() else { return };
    let files = server.files();
    fs::write(server.local("old"), "keep").unwrap();
    symlink("nowhere", server.local("dangling")).unwrap();
    for name in ["old", "dangling"] {
        let error = write(&*files, &server.path(name), b"new").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{name}");
    }
    assert_eq!(fs::read(server.local("old")).unwrap(), b"keep");

    struct Failing(usize);
    impl Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::Error::other("the disk fell out"));
            }
            self.0 -= 1;
            Ok(buf.len())
        }
    }
    let error = files.write(&server.path("half"), &mut Failing(100), NewFile::default());
    assert_eq!(error.unwrap_err().to_string(), "the disk fell out");
    assert!(!server.local("half").exists());
}

#[test]
fn folders_links_and_removing() {
    let Some(server) = Server::new() else { return };
    let files = server.files();
    files.make_dir(&server.path("d")).unwrap();
    let again = files.make_dir(&server.path("d")).unwrap_err();
    assert_eq!(again.kind(), ErrorKind::AlreadyExists);
    files.make_link(&server.path("l"), b"d/target").unwrap();
    assert_eq!(fs::read_link(server.local("l")).unwrap(), Path::new("d/target"));
    assert_eq!(files.read_link(&server.path("l")).unwrap(), b"d/target");
    let again = files.make_link(&server.path("l"), b"other").unwrap_err();
    assert_eq!(again.kind(), ErrorKind::AlreadyExists);

    write(&*files, &server.path("d/f"), b"x").unwrap();
    assert!(files.remove(&server.path("d"), true).is_err(), "not empty");
    files.remove(&server.path("d/f"), false).unwrap();
    files.remove(&server.path("d"), true).unwrap();
    files.remove(&server.path("l"), false).unwrap();
    assert_eq!(fs::read_dir(server.local("")).unwrap().count(), 0);
    let gone = files.remove(&server.path("l"), false).unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);

    // Root may write anywhere, so there is nothing to check then.
    fs::create_dir(server.local("sealed")).unwrap();
    fs::set_permissions(server.local("sealed"), fs::Permissions::from_mode(0o500)).unwrap();
    if fs::write(server.local("sealed/probe"), "").is_err() {
        let denied = files.make_dir(&server.path("sealed/d")).unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
    }
}

#[test]
fn renaming_replaces_only_when_told() {
    let Some(server) = Server::new() else { return };
    let remote = server.remote();
    let put = |name: &str, content: &str| fs::write(server.local(name), content).unwrap();
    let get = |name: &str| fs::read_to_string(server.local(name)).unwrap();
    put("a", "A");
    put("b", "B");
    fs::create_dir(server.local("folder")).unwrap();
    let kept = remote.rename(&server.path("a"), &server.path("b"), false).unwrap_err();
    assert_eq!(kept.kind(), ErrorKind::AlreadyExists);
    assert_eq!((get("a").as_str(), get("b").as_str()), ("A", "B"));
    remote.rename(&server.path("a"), &server.path("c"), false).unwrap();
    remote.rename(&server.path("c"), &server.path("b"), true).unwrap();
    assert_eq!(get("b"), "A");
    assert!(remote.rename(&server.path("b"), &server.path("folder"), true).is_err());
    assert!(remote.rename(&server.path("gone"), &server.path("b"), true).is_err());
    assert_eq!(get("b"), "A");
}

#[test]
fn renaming_without_the_extension() {
    let Some(server) = Server::new() else { return };
    let mut conn = server.machines.connection("box").unwrap();
    // The same connection as a server without extensions would have it.
    server.machines.slots.lock().unwrap().clear();
    Arc::get_mut(&mut conn).expect("no one else has it").forget_extensions();
    let remote = remote::Remote(conn);
    let get = |name: &str| fs::read_to_string(server.local(name)).unwrap();
    fs::write(server.local("a"), "A").unwrap();
    fs::write(server.local("b"), "B").unwrap();
    fs::create_dir(server.local("folder")).unwrap();
    assert!(remote.rename(&server.path("gone"), &server.path("b"), true).is_err());
    assert!(remote.rename(&server.path("a"), &server.path("folder"), true).is_err());
    remote.rename(&server.path("a"), &server.path("a"), true).unwrap();
    assert_eq!((get("a").as_str(), get("b").as_str()), ("A", "B"));
    remote.rename(&server.path("a"), &server.path("b"), true).unwrap();
    assert_eq!(get("b"), "A");
    assert_eq!(fs::read_dir(server.local("")).unwrap().count(), 2, "nothing left aside");
}

#[test]
fn many_threads_on_one_connection() {
    let Some(server) = Server::new() else { return };
    thread::scope(|scope| {
        for who in 0..16 {
            let server = &server;
            scope.spawn(move || {
                let files = server.files();
                let content = noise(200_000 + who);
                let path = server.path(format!("{who}"));
                write(&*files, &path, &content).unwrap();
                for _ in 0..5 {
                    assert!(read_all(&*files, &path).unwrap() == content);
                    assert_eq!(files.stat(&path).unwrap().size, content.len() as u64);
                }
            });
        }
    });
    assert_eq!(server.lines("pids").len(), 1);
}

#[test]
fn a_lost_connection_is_made_anew() {
    let Some(server) = Server::new() else { return };
    let files = server.files();
    write(&*files, &server.path("f"), &noise(1 << 20)).unwrap();
    let mut file = files.read(&server.path("f")).unwrap();
    file.read_exact(&mut [0; 10]).unwrap();
    let pid = server.lines("pids").remove(0);
    assert!(Command::new("kill").arg(&pid).status().unwrap().success());
    let start = Instant::now();
    while files.stat(&server.path("f")).is_ok() {
        assert!(start.elapsed() < Duration::from_secs(20));
    }
    let lost = files.stat(&server.path("f")).unwrap_err();
    assert_eq!(lost.kind(), ErrorKind::ConnectionAborted);
    assert!(file.read_to_end(&mut Vec::new()).is_err());
    assert_eq!(server.files().stat(&server.path("f")).unwrap().size, 1 << 20);
    assert_eq!(server.lines("pids").len(), 2);
}

#[test]
fn dropping_ends_ssh_even_if_it_lingers() {
    let Some(server) = server_program() else { return };
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pid");
    // Stays after its input has closed.
    let script = format!("echo $$ > '{}'\n'{}'\nexec sleep 60", pid.display(), server.display());
    let machines = machines(stand_in(dir.path(), &script));
    let files = machines.connect("box").unwrap();
    let start = Instant::now();
    drop((files, machines));
    assert!(start.elapsed() < Duration::from_millis(500), "dropping does not wait");
    let pid = fs::read_to_string(pid).unwrap();
    let alive = || {
        let check = ["-c", "kill -0 $0 2>/dev/null", pid.trim()];
        Command::new("sh").args(check).status().unwrap().success()
    };
    while alive() {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(20));
    }
}

fn failure(machines: &Machines, target: &str) -> String {
    format!("{:#}", machines.connect(target).err().expect("no connection"))
}

#[test]
fn what_ssh_says_is_passed_on() {
    let dir = tempfile::tempdir().unwrap();
    let script = "echo 'Host key verification failed.' >&2; exit 255";
    let refused = machines(stand_in(dir.path(), script));
    let error = failure(&refused, "box");
    assert!(error.contains("Run `ssh box` in the shell (Ctrl+O)"), "{error}");

    // Something left behind may keep the error stream open.
    let dir = tempfile::tempdir().unwrap();
    let script = "echo 'Connection refused' >&2; sleep 20 >/dev/null </dev/null & exit 255";
    let error = failure(&machines(stand_in(dir.path(), script)), "box");
    assert!(error.contains("box refused the connection"), "{error}");
}

#[test]
fn a_slow_machine_keeps_only_its_own_waiting() {
    let Some(server) = server_program() else { return };
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("count");
    let script = format!(
        "case \"$*\" in *' slow sftp') echo >> '{}'; sleep 2; exit 255;; esac\nexec '{}'",
        count.display(),
        server.display()
    );
    let machines = machines(stand_in(dir.path(), &script));
    thread::scope(|scope| {
        let slow: Vec<_> = (0..4).map(|_| scope.spawn(|| failure(&machines, "slow"))).collect();
        while !count.exists() {
            thread::sleep(Duration::from_millis(10));
        }
        let start = Instant::now();
        machines.connect("quick").unwrap();
        assert!(start.elapsed() < Duration::from_millis(1500));
        for waiter in slow {
            assert!(waiter.join().unwrap().contains("ssh"));
        }
    });
    assert_eq!(fs::read_to_string(&count).unwrap().lines().count(), 1, "one attempt for all");
    // Later ones try again.
    failure(&machines, "slow");
    assert_eq!(fs::read_to_string(&count).unwrap().lines().count(), 2);
}

#[test]
fn a_file_left_aside_is_put_back_on_the_next_connection() {
    let Some(server) = Server::new() else { return };
    let remote = server.remote();
    let put = |name: &str, content: &str| fs::write(server.local(name), content).unwrap();
    let get = |name: &str| fs::read_to_string(server.local(name)).ok();
    put("conf.nfar-1", "old");
    put("temp", "new");
    // Not ours to move: nothing of this process's put it there.
    put("other.nfar-1", "someone's");
    remote.strand(
        io::Error::other("lost"),
        &server.path("temp"),
        &server.path("conf"),
        server.path("conf.nfar-1"),
    );
    assert!(remote.remove(&server.path("temp"), false).is_err());
    server.files();
    assert_eq!(get("conf").as_deref(), Some("old"));
    assert_eq!((get("conf.nfar-1"), get("other")), (None, None));
    assert_eq!(get("temp").as_deref(), Some("new"));
    server.files().remove(&server.path("temp"), false).unwrap();

    // A name that has been taken since is left alone.
    put("conf.nfar-2", "older");
    remote.strand(
        io::Error::other("lost"),
        &server.path("temp"),
        &server.path("conf"),
        server.path("conf.nfar-2"),
    );
    server.files();
    assert_eq!(get("conf").as_deref(), Some("old"));
    assert_eq!(get("conf.nfar-2").as_deref(), Some("older"));
}

/// Root may write anything and give files to anyone, so where the tests run as
/// root the server runs as `nobody`, also in the group 4. `None` where that
/// cannot be set up.
fn server_of_a_plain_user() -> Option<(Server, bool)> {
    let server = Server::new()?;
    let root = fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0);
    if root {
        if !Path::new("/usr/bin/setpriv").exists() {
            return None;
        }
        for (folder, mode) in [(server.root.clone(), 0o755), (server.local(""), 0o777)] {
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        }
        let script = format!(
            "cd '{}' && exec setpriv --reuid=65534 --regid=65534 --groups=4 '{}'",
            server.local("").display(),
            server_program()?.display()
        );
        stand_in(&server.root, &script);
    }
    Some((server, root))
}

/// A file with these permissions, and as root this owner and group.
fn owned(server: &Server, name: &str, mode: u32, owner: Option<(u32, u32)>) {
    let path = server.local(name);
    fs::write(&path, "old").unwrap();
    if let Some((user, group)) = owner {
        std::os::unix::fs::chown(&path, Some(user), Some(group)).unwrap();
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Save "new" over `name`, and say what is there then.
fn save(server: &Server, name: &str) -> (anyhow::Result<bool>, String, u32, u32, u32) {
    let edited = server.root.join("edited");
    fs::write(&edited, "new").unwrap();
    let result = crate::files::store(&*server.files(), &edited, &server.path(name), None, false);
    let meta = fs::metadata(server.local(name)).unwrap();
    let content = fs::read_to_string(server.local(name)).unwrap();
    (result, content, meta.uid(), meta.gid(), meta.mode() & 0o7777)
}

/// Nothing but `name` is left where it was saved.
fn alone(server: &Server) -> bool {
    fs::read_dir(server.local("")).unwrap().count() == 1
}

#[test]
fn a_file_that_may_not_be_written_is_not_replaced() {
    let Some((server, root)) = server_of_a_plain_user() else { return };
    owned(&server, "locked", 0o440, root.then_some((65534, 65534)));
    let (result, content, ..) = save(&server, "locked");
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("cannot save over this file"), "{error}");
    assert_eq!(content, "old");
    assert!(alone(&server));
}

#[test]
fn saving_keeps_the_owner_and_group() {
    let Some(server) = Server::new() else { return };
    // Only root can set up a file of somebody else's.
    if fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0) {
        owned(&server, "theirs", 0o2640, Some((33, 33)));
        let (result, content, user, group, mode) = save(&server, "theirs");
        assert!(result.unwrap());
        assert_eq!((content.as_str(), user, group, mode), ("new", 33, 33, 0o2640));
    }
    let Some((server, true)) = server_of_a_plain_user() else { return };
    owned(&server, "shared", 0o660, Some((65534, 4)));
    let (result, content, user, group, mode) = save(&server, "shared");
    assert!(result.unwrap());
    assert_eq!((content.as_str(), user, group, mode), ("new", 65534, 4, 0o660));
}

#[test]
fn an_owner_that_cannot_be_kept_is_asked_about() {
    let Some((server, true)) = server_of_a_plain_user() else { return };
    owned(&server, "roots", 0o666, Some((0, 0)));
    let (result, content, user, group, _) = save(&server, "roots");
    let error = result.unwrap_err();
    assert!(error.downcast_ref::<crate::files::NewOwner>().is_some(), "{error:#}");
    assert_eq!((content.as_str(), user, group), ("old", 0, 0));
    assert!(alone(&server));

    let edited = server.root.join("edited");
    let agreed = crate::files::store(&*server.files(), &edited, &server.path("roots"), None, true);
    assert!(agreed.unwrap());
    let meta = fs::metadata(server.local("roots")).unwrap();
    assert_eq!(
        (meta.uid(), fs::read_to_string(server.local("roots")).unwrap()),
        (65534, "new".into())
    );
    assert!(alone(&server));
}

#[test]
fn the_pool_lets_go_of_a_dead_connection() {
    let Some(server) = Server::new() else { return };
    let conn = server.machines.connection("box").unwrap();
    let dead = Arc::downgrade(&conn);
    let pid = server.lines("pids").remove(0);
    assert!(Command::new("kill").arg(&pid).status().unwrap().success());
    let start = Instant::now();
    while conn.alive() {
        assert!(start.elapsed() < Duration::from_secs(20));
        thread::sleep(Duration::from_millis(10));
    }
    drop(conn);
    let fresh = server.machines.connection("box").unwrap();
    assert!(fresh.alive());
    assert!(dead.upgrade().is_none(), "something still holds the dead one");
}
