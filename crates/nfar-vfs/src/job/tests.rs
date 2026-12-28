use super::*;
use crate::files::{Disk, Item, NewFile, join};
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::sync::Mutex;
use std::sync::mpsc::Receiver;
use std::time::SystemTime;
use tempfile::TempDir;

#[derive(Clone)]
enum Node {
    Folder,
    File(Vec<u8>, u32),
    Link(Vec<u8>),
}

/// The folder listed, the listings to let by, the one above it to replace and
/// what the link there leads to.
type SwapAbove = (Vec<u8>, u32, Vec<u8>, Vec<u8>);

#[derive(Default)]
struct State {
    nodes: BTreeMap<Vec<u8>, Node>,
    /// Extra things a folder claims to hold, as a hostile side may.
    claims: Vec<(Vec<u8>, Item)>,
    /// How many times each operation on each path fails.
    failures: Vec<(&'static str, Vec<u8>, u32)>,
    delay: Duration,
    panics: bool,
    /// What a file becomes just after it has been read for the first time.
    edits: Vec<(Vec<u8>, Vec<u8>)>,
    /// Folders that become links to another just after this operation on them.
    swaps: Vec<(&'static str, u32, Vec<u8>, Vec<u8>)>,
    /// The same, for a folder above the one listed: what is listed, after how
    /// many times, and the folder that becomes a link to another.
    swaps_above: Vec<SwapAbove>,
    /// What every entry says about when it was last written.
    modified: Option<SystemTime>,
    /// How many times something has been asked about.
    asked: u32,
    /// How many times a folder has been listed.
    listed: u32,
    /// Folders in which a marker is refused, as often as said.
    denied: Vec<(Vec<u8>, u32)>,
}

/// A machine or an archive in memory.
#[derive(Default)]
struct Memory(Arc<Mutex<State>>);

struct Slow(io::Cursor<Vec<u8>>, Duration, bool);

impl Read for Slow {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        thread::sleep(self.1);
        // Fail half way, when told to.
        if self.2 && self.0.position() > 0 {
            return Err(io::Error::other("the line dropped"));
        }
        let most = buf.len().min(1024);
        self.0.read(&mut buf[..most])
    }
}

fn item(name: &[u8], node: &Node) -> Item {
    let (kind, size, mode) = match node {
        Node::Folder => (ItemKind::Folder, 0, 0o755),
        Node::File(data, mode) => (ItemKind::File, data.len() as u64, *mode),
        Node::Link(_) => (ItemKind::Link { to_folder: false }, 0, 0o777),
    };
    Item {
        name: name.to_vec(),
        kind,
        size,
        modified: None,
        mode: Some(mode),
        owner: String::new(),
        group: String::new(),
    }
}

impl Memory {
    /// Put a link where the folder was, as someone else might at any moment.
    fn swap(state: &mut State, op: &str, path: &[u8]) {
        let Some(at) = state.swaps.iter().position(|s| s.0 == op && s.2 == path) else { return };
        if state.swaps[at].1 > 0 {
            state.swaps[at].1 -= 1;
            return;
        }
        let (_, _, path, target) = state.swaps.remove(at);
        state.nodes.retain(|p, _| child(&path, p).is_none());
        state.nodes.insert(path, Node::Link(target));
    }

    fn with(nodes: &[(&str, Node)]) -> Memory {
        let memory = Memory::default();
        let mut state = memory.0.lock().unwrap();
        state.nodes.insert(b"/".to_vec(), Node::Folder);
        for (path, node) in nodes {
            state.nodes.insert(path.as_bytes().to_vec(), node.clone());
        }
        drop(state);
        memory
    }

    fn fail(&self, op: &'static str, path: &str, times: u32) {
        self.0.lock().unwrap().failures.push((op, path.into(), times));
    }

    fn trip(state: &mut State, op: &str, path: &[u8]) -> io::Result<()> {
        for (what, at, times) in &mut state.failures {
            if *what == op && at == path && *times > 0 {
                *times -= 1;
                return Err(io::Error::other(format!("{op} failed")));
            }
        }
        Ok(())
    }

    fn has(&self, path: &str) -> bool {
        self.0.lock().unwrap().nodes.contains_key(path.as_bytes())
    }

    fn data(&self, path: &str) -> Vec<u8> {
        match &self.0.lock().unwrap().nodes[path.as_bytes()] {
            Node::File(data, _) => data.clone(),
            _ => panic!("{path} is not a file"),
        }
    }

    fn paths(&self) -> Vec<String> {
        let state = self.0.lock().unwrap();
        state.nodes.keys().map(|k| String::from_utf8_lossy(k).into_owned()).collect()
    }
}

/// Where `path` really is: links in its folders are followed.
fn through_links(state: &State, path: &[u8]) -> Vec<u8> {
    let mut names = path.split(|&b| b == b'/').filter(|n| !n.is_empty()).peekable();
    let mut found = b"/".to_vec();
    while let Some(name) = names.next() {
        found = join(false, &found, name);
        if let (Some(Node::Link(target)), true) = (state.nodes.get(&found), names.peek().is_some())
        {
            found = target.clone();
        }
    }
    found
}

fn child<'a>(dir: &[u8], path: &'a [u8]) -> Option<&'a [u8]> {
    let rest = path.strip_prefix(dir)?;
    let rest = if dir.ends_with(b"/") { rest } else { rest.strip_prefix(b"/")? };
    (!rest.is_empty() && !rest.contains(&b'/')).then_some(rest)
}

impl Files for Memory {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        let mut state = self.0.lock().unwrap();
        state.listed += 1;
        Self::trip(&mut state, "list", dir)?;
        // Opening a folder follows a link in its place.
        let dir = match state.nodes.get(&through_links(&state, dir)) {
            Some(Node::Link(target)) => target.clone(),
            _ => through_links(&state, dir),
        };
        let dir = dir.as_slice();
        let when = |name, node| Item { modified: state.modified, ..item(name, node) };
        let real = state.nodes.iter().filter_map(|(p, n)| child(dir, p).map(|name| when(name, n)));
        let claimed = state.claims.iter().filter(|c| c.0 == dir).map(|c| c.1.clone());
        let found = real.chain(claimed).collect();
        Self::swap(&mut state, "list", dir);
        if let Some(at) = state.swaps_above.iter().position(|s| s.0 == dir) {
            if state.swaps_above[at].1 > 0 {
                state.swaps_above[at].1 -= 1;
            } else {
                let (_, _, path, target) = state.swaps_above.remove(at);
                let below = [&path[..], b"/"].concat();
                state.nodes.retain(|p, _| !p.starts_with(&below));
                state.nodes.insert(path, Node::Link(target));
            }
        }
        Ok(found)
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        let mut state = self.0.lock().unwrap();
        state.asked += 1;
        Self::trip(&mut state, "stat", path)?;
        // Looking for another job's temporary file, by the folder it would be in.
        if let Some(at) = path.windows(7).position(|w| w == b"/.nfar-") {
            Self::trip(&mut state, "probe", &path[..at.max(1)])?;
        }
        assert!(!state.panics, "as asked");
        let path = &through_links(&state, path);
        let node = state.nodes.get(path).ok_or(io::Error::from(ErrorKind::NotFound))?;
        let name = path.rsplit(|&b| b == b'/').next().unwrap_or_default();
        Ok(Item { modified: state.modified, ..item(name, node) })
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        let mut state = self.0.lock().unwrap();
        Self::trip(&mut state, "read", path)?;
        let drops = Self::trip(&mut state, "read half", path).is_err();
        let delay = state.delay;
        let real = through_links(&state, path);
        let Some(Node::File(data, _)) = state.nodes.get_mut(&real) else {
            return Err(ErrorKind::NotFound.into());
        };
        let content = io::Cursor::new(data.clone());
        if let Some(at) = state.edits.iter().position(|e| e.0 == path) {
            let after = state.edits.remove(at).1;
            let Some(Node::File(data, _)) = state.nodes.get_mut(&real) else { unreachable!() };
            *data = after;
        }
        Self::swap(&mut state, "read", path);
        Ok(Box::new(Slow(content, delay, drops)))
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        match self.0.lock().unwrap().nodes.get(path) {
            Some(Node::Link(target)) => Ok(target.clone()),
            _ => Err(ErrorKind::InvalidInput.into()),
        }
    }

    fn write(&self, path: &[u8], content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        if self.0.lock().unwrap().nodes.contains_key(path) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        if let Some(at) = path.windows(7).position(|w| w == b"/.nfar-") {
            let mut state = self.0.lock().unwrap();
            Self::trip(&mut state, "marker", &path[..at.max(1)])?;
            let folder = &path[..at.max(1)];
            if let Some((_, times)) = state.denied.iter_mut().find(|d| d.0 == folder && d.1 > 0) {
                *times -= 1;
                return Err(ErrorKind::PermissionDenied.into());
            }
        }
        let mut data = Vec::new();
        content.read_to_end(&mut data)?;
        let mut state = self.0.lock().unwrap();
        let mode = new.mode.unwrap_or(0o644);
        let path = through_links(&state, path);
        state.nodes.insert(path, Node::File(data, mode));
        Ok(())
    }

    fn make_dir(&self, path: &[u8]) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.nodes.contains_key(path) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let path = through_links(&state, path);
        state.nodes.insert(path, Node::Folder);
        Ok(())
    }

    fn make_link(&self, path: &[u8], target: &[u8]) -> io::Result<()> {
        self.0.lock().unwrap().nodes.insert(path.to_vec(), Node::Link(target.to_vec()));
        Ok(())
    }

    fn remove(&self, path: &[u8], is_dir: bool) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        Self::trip(&mut state, "remove", path)?;
        let path = &through_links(&state, path);
        if is_dir && state.nodes.keys().any(|p| child(path, p).is_some()) {
            return Err(ErrorKind::DirectoryNotEmpty.into());
        }
        state.nodes.remove(path).map(drop).ok_or(ErrorKind::NotFound.into())
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        Self::trip(&mut state, "rename", from)?;
        let (from, to) = (&*through_links(&state, from), &*through_links(&state, to));
        if !replace && state.nodes.contains_key(to) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let below = [from, b"/"].concat();
        let moved: Vec<Vec<u8>> =
            state.nodes.keys().filter(|p| *p == from || p.starts_with(&below)).cloned().collect();
        if moved.is_empty() {
            return Err(ErrorKind::NotFound.into());
        }
        for old in moved {
            let node = state.nodes.remove(&old).unwrap();
            state.nodes.insert([to, &old[from.len()..]].concat(), node);
        }
        Ok(())
    }
}

/// `ssh://h/...` is the machine, also known as `ssh://me@h/...`; `ssh://o/...`
/// another one; `ssh://d/...` this disk seen as a machine; `arc:/...` the
/// archive; and the rest the disk.
struct World {
    other: Arc<Memory>,
    machine: Arc<Memory>,
    archive: Arc<Memory>,
    disk: TempDir,
}

impl World {
    fn new(nodes: &[(&str, Node)]) -> World {
        World {
            other: Arc::new(Memory::with(&[])),
            machine: Arc::new(Memory::with(nodes)),
            archive: Arc::new(Memory::with(nodes)),
            disk: TempDir::new().unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.disk.path().join(name)
    }

    fn start(&self, request: JobRequest) -> (Receiver<JobEvent>, Arc<AtomicBool>) {
        let memory = |m: &Arc<Memory>| -> Arc<dyn Files> { m.clone() };
        let sides = [
            ("ssh://h", memory(&self.machine), SideKind::Machine),
            ("ssh://me@h", memory(&self.machine), SideKind::Machine),
            ("ssh://o", memory(&self.other), SideKind::Machine),
            ("ssh://d", Arc::new(Disk), SideKind::Machine),
            ("arc:", memory(&self.archive), SideKind::Archive),
            // The machine again, listing no names that begin with a dot.
            ("ssh://dot", Arc::new(HidesDots(self.machine.clone())), SideKind::Machine),
            ("ssh://me@dot", Arc::new(HidesDots(self.machine.clone())), SideKind::Machine),
            // The other machine again, with names that ignore case and form.
            ("ssh://f", Arc::new(Folding(self.other.clone())), SideKind::Machine),
        ];
        let open = move |path: &Path| -> Opened {
            let text = path.to_str().unwrap();
            let found = sides.iter().find_map(|(base, files, kind)| {
                let rest =
                    text.strip_prefix(base).filter(|r| r.is_empty() || r.starts_with('/'))?;
                Some((base, files, kind, format!("/{}", rest.trim_matches('/'))))
            });
            let (files, kind, base, inner) = match found {
                Some((base, files, kind, inner)) => (files.clone(), *kind, *base, inner),
                None => (Arc::new(Disk) as Arc<dyn Files>, SideKind::Disk, "", text.to_owned()),
            };
            Ok((Side { files, kind, base: base.into() }, inner.into_bytes()))
        };
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        run_on(open, request, tx, cancel.clone());
        (rx, cancel)
    }

    /// Run to the end, answering questions as told.
    fn run(
        &self,
        request: JobRequest,
        conflicts: &[ConflictReply],
        errors: &[ErrorReply],
    ) -> Report {
        let (rx, _) = self.start(request);
        finish(rx, conflicts, errors)
    }
}

#[derive(Debug, Default)]
struct Report {
    conflicts: usize,
    errors: Vec<String>,
    cancelled: bool,
    skipped: u64,
    progress: Progress,
}

fn finish(rx: Receiver<JobEvent>, conflicts: &[ConflictReply], errors: &[ErrorReply]) -> Report {
    let mut report = Report::default();
    let mut conflicts = conflicts.iter();
    let mut errors = errors.iter();
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("the job went quiet") {
            JobEvent::Progress(_, progress) => report.progress = progress,
            JobEvent::Conflict { reply, .. } => {
                report.conflicts += 1;
                let answer = conflicts.next().cloned().unwrap_or(ConflictReply::Cancel);
                reply.send(answer).unwrap();
            }
            JobEvent::Error { message, reply, .. } => {
                report.errors.push(message);
                reply.send(errors.next().copied().unwrap_or(ErrorReply::Skip)).unwrap();
            }
            JobEvent::Done { cancelled, skipped, moved, .. } => {
                assert!(moved.is_empty());
                report.cancelled = cancelled;
                report.skipped = skipped;
                return report;
            }
        }
    }
}

fn file(text: &str) -> Node {
    Node::File(text.into(), 0o644)
}

fn copy(source: impl Into<PathBuf>, dest: impl Into<PathBuf>) -> JobRequest {
    JobRequest::Copy { sources: vec![source.into()], dest: dest.into() }
}

fn moving(source: impl Into<PathBuf>, dest: impl Into<PathBuf>) -> JobRequest {
    JobRequest::Move { sources: vec![source.into()], dest: dest.into() }
}

fn tree() -> Vec<(&'static str, Node)> {
    vec![
        ("/d", Node::Folder),
        ("/d/sub", Node::Folder),
        ("/d/sub/a", file("alpha")),
        ("/d/run", Node::File(b"#!".to_vec(), 0o4755)),
        ("/d/link", Node::Link(b"sub/a".to_vec())),
    ]
}

/// Every name below a disk folder.
fn names(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        out.push(entry.file_name().into_string().unwrap());
        if entry.file_type().unwrap().is_dir() {
            let name = entry.file_name().into_string().unwrap();
            out.extend(names(&entry.path()).into_iter().map(|n| format!("{name}/{n}")));
        }
    }
    out.sort();
    out
}

#[cfg(unix)]
#[test]
fn a_tree_comes_over_with_links_as_links_and_no_set_id() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new(&tree());
    let report = world.run(copy("ssh://h/d", world.disk.path()), &[], &[]);
    assert_eq!(report.errors, Vec::<String>::new());
    assert!(!report.cancelled);
    assert_eq!((report.progress.files_done, report.progress.files_total), (3, 3));
    assert_eq!((report.progress.bytes_done, report.progress.bytes_total), (7, 7));
    let d = world.path("d");
    assert_eq!(names(&d), ["link", "run", "sub", "sub/a"]);
    assert_eq!(fs::read_link(d.join("link")).unwrap(), Path::new("sub/a"));
    let mode = fs::metadata(d.join("run")).unwrap().permissions().mode();
    // How much of 0o755 is left is up to the umask.
    assert_eq!(mode & 0o7000, 0);
    assert_eq!(mode & 0o700, 0o700);
    assert!(world.machine.has("/d/sub/a"));
}

#[test]
fn a_move_deletes_only_what_arrived() {
    let world = World::new(&[]);
    fs::create_dir(world.path("d")).unwrap();
    fs::write(world.path("d/a"), "alpha").unwrap();
    fs::write(world.path("d/b"), "beta").unwrap();
    let report = world.run(moving(world.path("d"), "ssh://h/"), &[], &[]);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(world.machine.data("/d/a"), b"alpha");
    assert!(!world.path("d").exists());

    // A file that fails half way stays at the source, and leaves nothing behind.
    world.machine.fail("read half", "/d/a", 1);
    let long = "x".repeat(3000);
    world.machine.0.lock().unwrap().nodes.insert(b"/d/a".to_vec(), file(&long));
    let report = world.run(moving("ssh://h/d", world.disk.path()), &[], &[ErrorReply::Skip]);
    assert_eq!(report.errors, ["the line dropped"]);
    assert_eq!(report.skipped, 1);
    assert_eq!(names(&world.path("d")), ["b"]);
    assert_eq!(world.machine.paths(), ["/", "/d", "/d/a"]);
    assert_eq!(report.progress.bytes_done, 4);
}

#[test]
fn retry_tries_again_and_cancel_stops() {
    let world = World::new(&[("/a", file("alpha"))]);
    world.machine.fail("read", "/a", 1);
    let report = world.run(copy("ssh://h/a", world.disk.path()), &[], &[ErrorReply::Retry]);
    assert_eq!((report.errors.len(), report.skipped), (1, 0));
    assert_eq!(fs::read(world.path("a")).unwrap(), b"alpha");

    world.machine.fail("read", "/a", 1);
    let report = world.run(copy("ssh://h/a", world.path("b")), &[], &[ErrorReply::Cancel]);
    assert!(report.cancelled);
    assert_eq!(names(world.disk.path()), ["a"]);
}

#[test]
fn cancel_stops_in_the_middle_of_a_file() {
    let world = World::new(&[]);
    let big = Node::File(vec![7; 1 << 20], 0o644);
    world.machine.0.lock().unwrap().nodes.insert(b"/big".to_vec(), big);
    world.machine.0.lock().unwrap().delay = Duration::from_millis(10);
    let (rx, cancel) = world.start(copy("ssh://h/big", world.disk.path()));
    while !matches!(rx.recv().unwrap(), JobEvent::Progress(_, p) if p.file_done > 0) {}
    cancel.store(true, Ordering::SeqCst);
    let started = Instant::now();
    let report = finish(rx, &[], &[]);
    assert!(report.cancelled);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(names(world.disk.path()).is_empty());
}

#[test]
fn names_that_lead_elsewhere_are_refused() {
    let world = World::new(&[("/d", Node::Folder), ("/d/good", file("ok"))]);
    let evil: [&[u8]; 6] = [b"", b".", b"..", b"../out", b"/etc/x", b"a\0b"];
    for name in evil {
        let claim = item(name, &file("evil"));
        world.machine.0.lock().unwrap().claims.push((b"/d".to_vec(), claim));
    }
    fs::create_dir(world.path("into")).unwrap();
    let report = world.run(copy("ssh://h/d", world.path("into")), &[], &[]);
    assert_eq!(report.errors.len(), evil.len());
    assert!(report.errors.iter().all(|e| e.starts_with("refusing the name")));
    assert_eq!(names(world.disk.path()), ["into", "into/d", "into/d/good"]);

    // Moving keeps the folder that could not all be taken.
    let report = world.run(moving("ssh://h/d", world.path("moved")), &[], &[]);
    assert_eq!(report.skipped, evil.len() as u64);
    assert!(world.machine.has("/d"));
}

#[cfg(unix)]
#[test]
fn nothing_is_written_through_a_link_that_was_copied() {
    let world = World::new(&[("/d", Node::Folder)]);
    let outside = world.path("outside");
    fs::create_dir(&outside).unwrap();
    let target = outside.to_str().unwrap().as_bytes().to_vec();
    {
        let mut state = world.machine.0.lock().unwrap();
        state.nodes.insert(b"/d/a".to_vec(), Node::Link(target));
        // The same name again, now said to be a folder with a file in it.
        state.claims.push((b"/d".to_vec(), item(b"a", &Node::Folder)));
        state.claims.push((b"/d/a".to_vec(), item(b"passwd", &file("x"))));
    }
    let report = world.run(copy("ssh://h/d", world.path("got")), &[ConflictReply::Skip], &[]);
    assert!(!report.cancelled, "{report:?}");
    assert!(names(&outside).is_empty());
    assert!(world.path("got/a").is_symlink());
}

#[test]
fn conflicts_are_asked_and_obeyed() {
    let nodes = [("/a", file("new a")), ("/b", file("new b")), ("/c", file("new c"))];
    let world = World::new(&nodes);
    for name in ["a", "b", "c"] {
        fs::write(world.path(name), "old").unwrap();
    }
    let sources = ["ssh://h/a", "ssh://h/b", "ssh://h/c"].map(PathBuf::from).to_vec();
    let request = JobRequest::Copy { sources, dest: world.disk.path().into() };
    let answers = [
        ConflictReply::Skip,
        ConflictReply::Rename("..".into()),
        ConflictReply::Rename("b2".into()),
        ConflictReply::OverwriteAll,
    ];
    let report = world.run(request, &answers, &[]);
    assert_eq!((report.conflicts, report.skipped), (4, 1));
    let read = |n| fs::read_to_string(world.path(n)).unwrap();
    assert_eq!(
        (read("a"), read("b"), read("b2"), read("c")),
        ("old".into(), "old".into(), "new b".into(), "new c".into())
    );
    assert_eq!(names(world.disk.path()), ["a", "b", "b2", "c"]);

    // A file cannot take a folder's place.
    fs::remove_file(world.path("a")).unwrap();
    fs::create_dir(world.path("a")).unwrap();
    let report = world.run(copy("ssh://h/a", world.disk.path()), &[], &[]);
    assert_eq!(report.errors, ["cannot replace a directory with a file"]);
}

#[test]
fn destinations_follow_the_local_rules() {
    let world = World::new(&[("/a", file("alpha")), ("/d", Node::Folder)]);
    // A new name, a folder to be made for a slash, and one that is there.
    world.run(copy("ssh://h/a", "ssh://h/b"), &[], &[]);
    world.run(copy("ssh://h/a", "ssh://h/new/deep/"), &[], &[]);
    world.run(copy("ssh://h/a", "ssh://h/d"), &[], &[]);
    assert_eq!(world.machine.data("/b"), b"alpha");
    assert_eq!(world.machine.data("/new/deep/a"), b"alpha");
    assert_eq!(world.machine.data("/d/a"), b"alpha");

    let sources = vec!["ssh://h/a".into(), "ssh://h/b".into()];
    let report = world.run(JobRequest::Copy { sources, dest: "ssh://h/d/a".into() }, &[], &[]);
    assert_eq!(report.errors, ["the destination is not a directory"]);
}

#[test]
fn a_folder_does_not_go_into_itself() {
    let mut nodes = tree();
    nodes.push(("/door", Node::Link(b"d".to_vec())));
    let world = World::new(&nodes);
    let before = world.machine.paths();
    for dest in ["ssh://h/d/sub/", "ssh://h/door/sub/x", "ssh://h/d/new/"] {
        let report = world.run(copy("ssh://h/d", dest), &[], &[]);
        assert_eq!(report.errors, ["cannot copy or move a directory into itself"], "{dest}");
    }
    let report = world.run(moving("ssh://h/d/run", "ssh://h/d"), &[], &[]);
    assert_eq!(report.errors, ["source and target are the same file"]);
    assert_eq!(world.machine.paths(), before);
}

#[test]
fn moving_on_one_machine_renames() {
    let world = World::new(&tree());
    world.machine.fail("read", "/d/sub/a", 1);
    world.machine.0.lock().unwrap().nodes.insert(b"/to".to_vec(), Node::Folder);
    let report = world.run(moving("ssh://h/d", "ssh://h/to"), &[], &[]);
    assert!(report.errors.is_empty(), "nothing is read");
    assert_eq!(world.machine.data("/to/d/sub/a"), b"alpha");
    assert!(!world.machine.has("/d"));
    assert_eq!(report.progress.files_done, 3);
}

#[test]
fn archives_are_only_read() {
    let world = World::new(&tree());
    let out = world.run(moving("arc:/d", world.disk.path()), &[], &[]);
    assert_eq!(out.errors, [READ_ONLY_SOURCE]);
    assert!(names(world.disk.path()).is_empty());
    fs::write(world.path("f"), "").unwrap();
    let into = world.run(copy(world.path("f"), "arc:/d"), &[], &[]);
    assert_eq!(into.errors, [READ_ONLY]);
    let wipe = world.run(JobRequest::Wipe { paths: vec!["arc:/d".into()] }, &[], &[]);
    assert_eq!(wipe.errors, [READ_ONLY]);
    let out = world.run(copy("arc:/d", world.disk.path()), &[], &[]);
    assert!(out.errors.is_empty());
    assert_eq!(fs::read(world.path("d/sub/a")).unwrap(), b"alpha");
}

#[test]
fn wipe_deletes_links_and_not_what_they_lead_to() {
    let mut nodes = tree();
    nodes.push(("/keep", Node::Folder));
    nodes.push(("/keep/me", file("me")));
    nodes.push(("/d/away", Node::Link(b"/keep".to_vec())));
    let world = World::new(&nodes);
    let trash = world.run(JobRequest::Trash { paths: vec!["ssh://h/d".into()] }, &[], &[]);
    assert_eq!(trash.errors, [NO_TRASH]);
    world.machine.fail("remove", "/d/run", 1);
    let wipe = world.run(JobRequest::Wipe { paths: vec!["ssh://h/d".into()] }, &[], &[]);
    assert_eq!(wipe.errors, ["remove failed"]);
    assert_eq!(world.machine.paths(), ["/", "/d", "/d/run", "/keep", "/keep/me"]);
    assert_eq!(wipe.progress.files_total, 4);
}

#[test]
fn a_panic_still_ends_the_job() {
    let world = World::new(&[("/a", file("alpha"))]);
    world.machine.0.lock().unwrap().panics = true;
    let report = world.run(copy("ssh://h/a", world.disk.path()), &[], &[]);
    assert!(report.cancelled);
    assert_eq!(report.errors, ["the job failed unexpectedly"]);
}

#[cfg(unix)]
#[test]
fn disk_to_disk_keeps_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new(&[]);
    fs::create_dir(world.path("d")).unwrap();
    fs::write(world.path("d/a"), "alpha").unwrap();
    fs::set_permissions(world.path("d/a"), fs::Permissions::from_mode(0o4700)).unwrap();
    fs::set_permissions(world.path("d"), fs::Permissions::from_mode(0o500)).unwrap();
    let report = world.run(copy(world.path("d"), world.path("e")), &[], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    let mode = |n| fs::metadata(world.path(n)).unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode("e/a"), mode("e")), (0o4700, 0o500));

    let report = world.run(moving(world.path("e"), world.path("f")), &[], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(!world.path("e").exists() && world.path("f/a").exists());
}

#[test]
fn names_windows_would_twist_are_known() {
    for bad in ["a\\b", "c:d", "NUL", "com1.txt", "x.", "x ", "Con .log", "a?b"] {
        assert!(!windows_name(bad.as_bytes()), "{bad}");
    }
    for good in ["a", "console", "com10", ".x", "lpt"] {
        assert!(windows_name(good.as_bytes()), "{good}");
    }
}

/// Through the real `Vfs`, which decides for itself what is in an archive.
fn real_run(request: JobRequest, conflicts: &[ConflictReply]) -> Report {
    let (tx, rx) = mpsc::channel();
    let _job = Vfs::default().start(request, tx);
    finish(rx, conflicts, &[])
}

#[test]
fn an_archive_file_as_a_destination_is_a_file_unless_a_slash_follows() {
    let dir = TempDir::new().unwrap();
    let (notes, zip) = (dir.path().join("notes"), dir.path().join("backup.zip"));
    fs::write(&notes, "n").unwrap();
    // An empty archive.
    let empty = [&b"PK\x05\x06"[..], &[0; 18]].concat();
    fs::write(&zip, &empty).unwrap();

    let into = real_run(copy(&notes, zip.join("")), &[]);
    assert_eq!(into.errors, [READ_ONLY]);
    assert_eq!(fs::read(&zip).unwrap(), empty);

    let over = real_run(copy(&notes, &zip), &[ConflictReply::Overwrite]);
    assert_eq!((over.conflicts, over.errors.len()), (1, 0), "{over:?}");
    assert_eq!(fs::read(&zip).unwrap(), b"n");
}

/// A tree as text: every path, with what is in the files.
fn everything(dir: &Path) -> Vec<String> {
    let show = |n: String| match fs::read_to_string(dir.join(&n)) {
        Ok(text) => format!("{n}={text}"),
        Err(_) => n,
    };
    names(dir).into_iter().map(show).collect()
}

#[test]
fn one_folder_under_two_names_loses_nothing() {
    let mut nodes = tree();
    nodes.push(("/f", file("precious")));
    nodes.push(("/empty", Node::Folder));
    let world = World::new(&nodes);
    let before = world.machine.paths();
    let same = "source and target are the same file";
    for (source, dest) in [
        ("ssh://h/f", "ssh://me@h/"),
        ("ssh://h/d", "ssh://me@h/"),
        ("ssh://h/empty", "ssh://me@h/"),
    ] {
        let report = world.run(moving(source, dest), &[ConflictReply::OverwriteAll], &[]);
        assert_eq!(report.errors, [same], "{source}");
        assert_eq!(world.machine.paths(), before, "{source}");
        assert_eq!(world.machine.data("/f"), b"precious");
    }

    // The disk, and the same folder reached as a machine. No machine has paths
    // like those of Windows.
    if cfg!(windows) {
        return;
    }
    fs::write(world.path("local"), "data").unwrap();
    let dest = format!("ssh://d{}", world.disk.path().display());
    for request in [moving(world.path("local"), &dest), copy(world.path("local"), &dest)] {
        let report = world.run(request, &[ConflictReply::Overwrite], &[]);
        assert_eq!(report.errors, [same]);
        assert_eq!(everything(world.disk.path()), ["local=data"]);
    }
}

#[test]
#[cfg(unix)]
fn a_folder_does_not_go_into_itself_under_another_name() {
    let mut nodes = tree();
    nodes.push(("/d/sub/in", Node::Folder));
    let world = World::new(&nodes);
    let before = world.machine.paths();
    for dest in ["ssh://me@h/d", "ssh://me@h/d/sub/in", "ssh://me@h/d/sub/new"] {
        for request in [copy("ssh://h/d", dest), moving("ssh://h/d", dest)] {
            let report = world.run(request, &[ConflictReply::OverwriteAll], &[]);
            assert_eq!(report.errors, ["cannot copy or move a directory into itself"], "{dest}");
            assert_eq!(world.machine.paths(), before, "{dest}");
        }
    }

    // A part of the source mounted elsewhere, so no names give it away.
    fs::create_dir_all(world.path("s/a/b")).unwrap();
    std::os::unix::fs::symlink(world.path("s/a/b"), world.path("mount")).unwrap();
    let source = format!("ssh://d{}", world.path("s").display());
    let report = world.run(copy(&source, world.path("mount")), &[], &[]);
    assert_eq!(report.errors, ["cannot copy or move a directory into itself"]);
    assert_eq!(everything(&world.path("s")), ["a", "a/b"]);
}

#[test]
fn a_new_name_in_the_same_folder_still_works() {
    let world = World::new(&[("/f", file("f")), ("/g", file("g"))]);
    world.run(moving("ssh://h/f", "ssh://me@h/new"), &[], &[]);
    let report = world.run(moving("ssh://h/new", "ssh://me@h/g"), &[ConflictReply::Overwrite], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(world.machine.paths(), ["/", "/g"]);
    assert_eq!(world.machine.data("/g"), b"f");
}

#[test]
fn a_source_that_cannot_be_told_from_the_target_is_kept() {
    let world = World::new(&[("/f", file("data"))]);
    world.machine.fail("probe", "/", 1);
    let report = world.run(moving("ssh://h/f", "ssh://o/"), &[], &[]);
    assert_eq!(report.errors, [UNPROVEN]);
    assert_eq!(world.machine.data("/f"), b"data");
    assert_eq!(world.other.data("/f"), b"data");
}

/// A machine whose names ignore case and Unicode form, as on macOS, and keep
/// the spelling they were first given.
struct Folding(Arc<Memory>);

impl Folding {
    fn key(name: &[u8]) -> String {
        String::from_utf8_lossy(name).to_lowercase().replace("e\u{301}", "\u{e9}")
    }

    /// The spelling already there, or the new one.
    fn stored(&self, path: &[u8]) -> Vec<u8> {
        let state = self.0.0.lock().unwrap();
        let mut found = b"/".to_vec();
        for name in path.split(|&b| b == b'/').filter(|n| !n.is_empty()) {
            let there = state.nodes.keys().find_map(|p| {
                child(&found, p).filter(|c| Self::key(c) == Self::key(name)).map(<[u8]>::to_vec)
            });
            found = join(false, &found, &there.unwrap_or_else(|| name.to_vec()));
        }
        found
    }
}

impl Files for Folding {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        self.0.list(&self.stored(dir))
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        self.0.stat(&self.stored(path))
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        self.0.read(&self.stored(path))
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        self.0.read_link(&self.stored(path))
    }

    fn make_link(&self, path: &[u8], target: &[u8]) -> io::Result<()> {
        self.0.make_link(&self.stored(path), target)
    }

    fn write(&self, path: &[u8], content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        self.0.write(&self.stored(path), content, new)
    }

    fn make_dir(&self, path: &[u8]) -> io::Result<()> {
        self.0.make_dir(&self.stored(path))
    }

    fn remove(&self, path: &[u8], is_dir: bool) -> io::Result<()> {
        self.0.remove(&self.stored(path), is_dir)
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> io::Result<()> {
        self.0.rename(&self.stored(from), &self.stored(to), replace)
    }
}

const TWICE: &str = "two of the sources have this name; rename or skip one";

#[test]
fn names_that_a_target_takes_for_one_are_not_written_over_each_other() {
    for (first, second) in [("Report", "report"), ("caf\u{e9}", "cafe\u{301}")] {
        for inside in [false, true] {
            // The two are either files, or folders with a file of one name. Not on
            // the disk, which may take them for one itself.
            let world = World::new(&[("/d", Node::Folder)]);
            let at = |name: &str| if inside { format!("d/{name}/x") } else { format!("d/{name}") };
            for (name, text) in [("0", "zero"), (second, "2nd"), (first, "1st")] {
                let nodes = &mut world.machine.0.lock().unwrap().nodes;
                if inside {
                    nodes.insert(format!("/d/{name}").into(), Node::Folder);
                }
                nodes.insert(format!("/{}", at(name)).into(), file(text));
            }
            let there = format!("ssh://o/{}", at("0").trim_end_matches('x').trim_end_matches('0'));
            world.run(copy(format!("ssh://h/{}", at("0")), there), &[], &[]);
            let report = world.run(
                moving("ssh://h/d", "ssh://f/"),
                &[ConflictReply::OverwriteAll, ConflictReply::Overwrite],
                &[],
            );
            assert_eq!(report.errors, [TWICE], "{first} {inside}: {report:?}");
            let kept = world.machine.paths();
            let files = [at("0"), at(first), at(second)];
            let left = files.iter().filter(|&f| kept.contains(&format!("/{f}")));
            assert_eq!(left.count(), 1, "{kept:?}");
            let far = world.other.paths();
            let written =
                far.iter().filter(|p| p.ends_with(&at(first)) || p.ends_with(&at(second)));
            assert_eq!(written.count(), 1, "{far:?}");
        }
    }
}

#[test]
fn names_that_differ_to_the_target_are_two_files() {
    let world = World::new(&[]);
    for name in ["Report", "report", "\u{e9}", "\u{fc}"] {
        let far = format!("/d/{name}");
        // Not from the disk, which may take two of them for one itself.
        world.other.0.lock().unwrap().nodes.insert(far.clone().into(), Node::Folder);
        world.other.0.lock().unwrap().nodes.insert(format!("{far}/x").into(), file(name));
        world.machine.0.lock().unwrap().nodes.insert(far.clone().into(), Node::Folder);
        world.machine.0.lock().unwrap().nodes.insert(format!("{far}/x").into(), file("old"));
    }
    for side in [&world.machine, &world.other] {
        side.0.lock().unwrap().nodes.insert(b"/d".to_vec(), Node::Folder);
    }
    let report = world.run(copy("ssh://o/d", "ssh://h/"), &[ConflictReply::OverwriteAll], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(world.machine.data("/d/report/x"), b"report");
    assert_eq!(world.machine.data("/d/\u{fc}/x"), "\u{fc}".as_bytes());
}

#[test]
fn a_source_written_to_during_a_move_is_kept_however_it_is_dated() {
    let now = SystemTime::now();
    let ahead = now + Duration::from_secs(3600);
    // A time within the second, one that a clock which is ahead gave, and none.
    for modified in [Some(now), Some(ahead), None] {
        let world = World::new(&[("/db", file("old"))]);
        let mut state = world.machine.0.lock().unwrap();
        state.modified = modified;
        state.edits.push((b"/db".to_vec(), b"new".to_vec()));
        drop(state);
        let report = world.run(moving("ssh://h/db", "ssh://o/"), &[], &[]);
        assert_eq!(report.errors, [CHANGED], "{modified:?}");
        assert_eq!(world.machine.data("/db"), b"new");
    }
}

#[test]
fn a_big_file_that_was_just_written_is_read_again_and_moved() {
    let big = Node::File(vec![7; (16 << 20) + 1], 0o644);
    let ahead = SystemTime::now() + Duration::from_secs(3600);
    // Written within the second, or by a clock that is ahead.
    for modified in [None, Some(ahead)] {
        let world = World::new(&[("/big", big.clone())]);
        world.machine.0.lock().unwrap().modified = modified;
        let report = world.run(moving("ssh://h/big", "ssh://o/"), &[], &[]);
        assert!(report.errors.is_empty(), "{modified:?}: {report:?}");
        assert!(!world.machine.has("/big") && world.other.has("/big"));
    }
}

#[test]
fn reading_a_source_again_shows_and_can_be_cancelled() {
    let world = World::new(&[("/big", Node::File(vec![7; 200 << 10], 0o644))]);
    world.machine.0.lock().unwrap().delay = Duration::from_millis(3);
    let (rx, cancel) = world.start(moving("ssh://h/big", "ssh://o/"));
    let mut shown = false;
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("the job went quiet") {
            // The file is counted once copied; what moves after that is the check.
            JobEvent::Progress(_, p) if p.files_done == 1 && p.file_done < p.file_total => {
                shown |= p.file_done > 0;
                if shown {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            JobEvent::Error { message, .. } => panic!("{message}"),
            JobEvent::Done { cancelled, .. } => {
                assert!(shown && cancelled);
                break;
            }
            _ => {}
        }
    }
    assert!(world.machine.has("/big") && world.other.has("/big"));
}

fn swapping(world: &World, (op, after): (&'static str, u32), path: &str, target: &str) {
    let swap = (op, after, path.as_bytes().to_vec(), target.as_bytes().to_vec());
    world.machine.0.lock().unwrap().swaps.push(swap);
}

#[test]
fn a_folder_that_turns_into_a_link_is_not_followed_to_delete() {
    let nodes = [
        ("/junk", Node::Folder),
        ("/junk/sub", Node::Folder),
        ("/keep", Node::Folder),
        ("/keep/precious", file("p")),
    ];
    let world = World::new(&nodes);
    // The first listing only counts.
    swapping(&world, ("list", 1), "/junk/sub", "/keep");
    let report = world.run(JobRequest::Wipe { paths: vec!["ssh://h/junk".into()] }, &[], &[]);
    assert_eq!(report.errors[0], SWAPPED, "{report:?}");
    assert!(world.machine.has("/keep/precious"));

    // The same while it is being moved away.
    let world = World::new(&nodes);
    world.machine.0.lock().unwrap().nodes.insert(b"/junk/sub/f".to_vec(), file("f"));
    swapping(&world, ("read", 0), "/junk/sub/f", "/keep");
    let report = world.run(moving("ssh://h/junk", "ssh://o/"), &[], &[]);
    assert!(!report.errors.is_empty(), "{report:?}");
    assert!(world.machine.has("/keep/precious"));
}

#[cfg(unix)]
#[test]
fn a_new_folder_that_turns_into_a_link_is_not_written_into() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new(&[("/src", Node::Folder), ("/src/sub", Node::Folder)]);
    world.machine.0.lock().unwrap().nodes.insert(b"/src/sub/f".to_vec(), file("payload"));
    let victim = world.path("victim");
    fs::create_dir(&victim).unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(world.path("dst")).unwrap();
    // The swap happens on the disk, when the job first reads the file.
    let (tx, rx) = mpsc::channel();
    let dst = world.path("dst/src/sub");
    let far = world.machine.clone();
    let open = move |path: &Path| -> Opened {
        let (files, kind, base, inner): (Arc<dyn Files>, _, _, _) =
            match path.to_str().unwrap().strip_prefix("ssh://h") {
                Some(rest) => {
                    let meddle = Meddling(far.clone(), dst.clone());
                    (Arc::new(meddle), SideKind::Machine, "ssh://h", rest.to_owned())
                }
                None => (Arc::new(Disk), SideKind::Disk, "", path.to_str().unwrap().to_owned()),
            };
        Ok((Side { files, kind, base: base.into() }, inner.into_bytes()))
    };
    let request = copy("ssh://h/src", world.path("dst"));
    run_on(open, request, tx, Arc::new(AtomicBool::new(false)));
    let report = finish(rx, &[], &[]);
    assert!(report.errors.iter().all(|e| e == SWAPPED) && !report.errors.is_empty());
    assert!(names(&victim).is_empty());
    assert_eq!(fs::metadata(&victim).unwrap().permissions().mode() & 0o7777, 0o700);
}

/// A machine which, as a file is read, turns a folder on this disk into a link
/// to `victim`.
#[cfg(unix)]
struct Meddling(Arc<Memory>, PathBuf);

#[cfg(unix)]
impl Files for Meddling {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        self.0.list(dir)
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        self.0.stat(path)
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        fs::remove_dir(&self.1)?;
        std::os::unix::fs::symlink("../../victim", &self.1)?;
        self.0.read(path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        self.0.read_link(path)
    }
}

/// One connection to a machine, which the first write through it cuts off.
struct Line {
    far: Arc<Memory>,
    first: bool,
    dead: AtomicBool,
}

impl Line {
    fn alive(&self) -> io::Result<&Memory> {
        match self.dead.load(Ordering::SeqCst) {
            false => Ok(&self.far),
            true => Err(io::Error::other("connection lost")),
        }
    }
}

impl Files for Line {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        self.alive()?.list(dir)
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        self.alive()?.stat(path)
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        self.alive()?.read(path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        self.alive()?.read_link(path)
    }

    fn write(&self, path: &[u8], content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        if self.first && path.ends_with(b".tmp") {
            self.alive()?.write(path, &mut content.take(2), new)?;
            self.dead.store(true, Ordering::SeqCst);
        }
        self.alive()?.write(path, content, new)
    }

    fn remove(&self, path: &[u8], is_dir: bool) -> io::Result<()> {
        self.alive()?.remove(path, is_dir)
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> io::Result<()> {
        self.alive()?.rename(from, to, replace)
    }
}

#[test]
fn a_retry_opens_the_lost_connection_again_and_clears_up() {
    for answer in [ErrorReply::Retry, ErrorReply::Skip] {
        let far = Arc::new(Memory::with(&[]));
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a"), "alpha").unwrap();
        let (memory, opened) = (far.clone(), AtomicU64::new(0));
        let open = move |path: &Path| -> Opened {
            let text = path.to_str().unwrap();
            Ok(match text.strip_prefix("ssh://h") {
                Some(rest) => {
                    let first = opened.fetch_add(1, Ordering::SeqCst) == 0;
                    let line = Line { far: memory.clone(), first, dead: AtomicBool::new(false) };
                    let side = Side {
                        files: Arc::new(line),
                        kind: SideKind::Machine,
                        base: "ssh://h".into(),
                    };
                    (side, rest.as_bytes().to_vec())
                }
                None => {
                    let side =
                        Side { files: Arc::new(Disk), kind: SideKind::Disk, base: "".into() };
                    (side, text.as_bytes().to_vec())
                }
            })
        };
        let (tx, rx) = mpsc::channel();
        let request = copy(dir.path().join("a"), "ssh://h/");
        run_on(open, request, tx, Arc::new(AtomicBool::new(false)));
        let report = finish(rx, &[], &[answer]);
        assert_eq!(report.errors, ["connection lost"]);
        // Skipped or not, what was half written is gone in the end.
        let expected: &[&str] = if answer == ErrorReply::Retry { &["/", "/a"] } else { &["/"] };
        assert_eq!(far.paths(), expected);
    }
}

#[cfg(unix)]
#[test]
fn what_comes_from_elsewhere_gets_no_more_than_the_umask_allows() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new(&[("/d", Node::Folder)]);
    let open = Node::File(b"hi".to_vec(), 0o6777);
    world.machine.0.lock().unwrap().nodes.insert(b"/d/open".to_vec(), open);
    let mode = |n: &str| fs::metadata(world.path(n)).unwrap().permissions().mode() & 0o7777;
    fs::create_dir(world.path("usual")).unwrap();
    let report = world.run(copy("ssh://h/d", world.disk.path()), &[], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    // The test's folder entries all say 0o755.
    assert_eq!((mode("d/open"), mode("d")), (mode("usual"), mode("usual") & 0o755));
}

#[test]
fn a_marker_that_cannot_be_written_does_not_let_a_folder_into_itself() {
    let nodes = [
        ("/d", Node::Folder),
        ("/d/f", file("f")),
        ("/d/sub", Node::Folder),
        ("/d/sub/g", file("g")),
    ];
    for request in [copy("ssh://h/d", "ssh://me@h/d/sub"), moving("ssh://h/d", "ssh://me@h/d/sub")]
    {
        let world = World::new(&nodes);
        let before = world.machine.paths();
        // Once, as when the connection is lost just then.
        world.machine.fail("marker", "/d/sub/d", 1);
        let report = world.run(request, &[], &[ErrorReply::Retry]);
        assert_eq!(report.errors, ["marker failed", INTO_ITSELF]);
        assert_eq!(world.machine.paths(), before);
    }
}

#[test]
fn a_folder_that_takes_no_marker_has_the_ones_below_looked_at() {
    // `/s/p/s` is what `/s` would be merged into, and takes nothing new.
    let world = World::new(&[
        ("/s", Node::Folder),
        ("/s/p", Node::Folder),
        ("/s/p/s", Node::Folder),
        ("/s/p/s/p", Node::Folder),
    ]);
    let before = world.machine.paths();
    world.machine.0.lock().unwrap().denied.push((b"/s/p/s".to_vec(), u32::MAX));
    let report = world.run(copy("ssh://h/s", "ssh://me@h/s/p"), &[], &[]);
    assert_eq!(report.errors, [INTO_ITSELF]);
    assert_eq!(world.machine.paths(), before);
}

#[test]
fn a_destination_that_cannot_be_looked_at_is_not_taken_for_a_new_name() {
    let nodes = [("/proj", Node::Folder), ("/proj/readme", file("r"))];
    for answer in [ErrorReply::Retry, ErrorReply::Skip] {
        let world = World::new(&nodes);
        world.other.0.lock().unwrap().nodes.insert(b"/existing".to_vec(), Node::Folder);
        world.other.fail("stat", "/existing", 1);
        let report = world.run(moving("ssh://h/proj", "ssh://o/existing"), &[], &[answer]);
        assert_eq!(report.errors, ["stat failed"]);
        if answer == ErrorReply::Retry {
            assert_eq!(
                world.other.paths(),
                ["/", "/existing", "/existing/proj", "/existing/proj/readme"]
            );
        } else {
            assert_eq!(world.other.paths(), ["/", "/existing"]);
            assert!(world.machine.has("/proj/readme"));
        }
    }
}

#[test]
fn a_link_does_not_replace_what_it_leads_to() {
    let link = |to: &str| Node::Link(to.into());
    let world = World::new(&[
        ("/real", file("precious")),
        ("/l", link("real")),
        ("/m", link("l")),
        ("/k", Node::Folder),
        ("/k/real", link("../real")),
    ]);
    let before = world.machine.paths();
    // By the link, by a chain of them, and by one that would lead elsewhere
    // from where it goes, over the file it leads to from where it is.
    for (source, dest) in [("l", "real"), ("m", "real"), ("m", "l"), ("k/real", "real")] {
        for there in ["ssh://h", "ssh://me@h"] {
            // Under another name of the machine, only what the new link would
            // lead to from where it goes is known.
            if source == "k/real" && there == "ssh://me@h" {
                continue;
            }
            let (source, dest) = (format!("ssh://h/{source}"), format!("{there}/{dest}"));
            for request in [copy(&source, &dest), moving(&source, &dest)] {
                let report = world.run(request, &[ConflictReply::Overwrite], &[]);
                assert_eq!(report.errors, [SAME_FILE], "{source} {dest}");
                assert_eq!(world.machine.paths(), before);
                assert_eq!(world.machine.data("/real"), b"precious");
            }
        }
    }

    // Spelled another way, on a machine that takes both for one.
    let mut state = world.other.0.lock().unwrap();
    state.nodes.insert(b"/Real".to_vec(), file("precious"));
    state.nodes.insert(b"/l".to_vec(), link("real"));
    drop(state);
    let report = world.run(moving("ssh://f/l", "ssh://f/Real"), &[ConflictReply::Overwrite], &[]);
    assert_eq!(report.errors, [SAME_FILE]);
    assert_eq!(world.other.data("/Real"), b"precious");

    // A link over another file is as it was.
    world.machine.0.lock().unwrap().nodes.insert(b"/other".to_vec(), file("o"));
    let report = world.run(copy("ssh://h/l", "ssh://h/other"), &[ConflictReply::Overwrite], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
}

#[test]
fn writing_over_many_files_without_latin_names_lists_their_folder_little() {
    // All of them look alike without what is not ASCII, and some are new.
    for new_every in [0_u32, 2] {
        let name = |i: u32| {
            let digit = |k: u32| char::from_u32(0x4e00 + (i >> (4 * k) & 15)).unwrap();
            format!("/d/{}{}{}.jpg", digit(0), digit(1), digit(2))
        };
        let world = World::new(&[("/d", Node::Folder)]);
        world.other.0.lock().unwrap().nodes.insert(b"/d".to_vec(), Node::Folder);
        for i in 0..1000 {
            world.other.0.lock().unwrap().nodes.insert(name(i).into(), file("new"));
            if new_every == 0 || i % new_every != 0 {
                world.machine.0.lock().unwrap().nodes.insert(name(i).into(), file("old"));
            }
        }
        let report = world.run(copy("ssh://o/d", "ssh://h/"), &[ConflictReply::OverwriteAll], &[]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(world.machine.data(&name(999)), b"new");
        let listed = world.machine.0.lock().unwrap().listed;
        assert!(listed <= 5, "{new_every}: {listed} listings");
    }
}

#[test]
fn a_swap_higher_up_is_seen_before_anything_below_is_deleted() {
    let nodes = [
        ("/junk", Node::Folder),
        ("/junk/a", Node::Folder),
        ("/junk/a/sub", Node::Folder),
        ("/junk/a/sub/f", file("j")),
        ("/keep", Node::Folder),
        ("/keep/sub", Node::Folder),
        ("/keep/sub/f", file("precious")),
    ];
    let wipe = JobRequest::Wipe { paths: vec!["ssh://h/junk".into()] };
    // The listings before the one that the job goes by: one to count, and for
    // a move one to see that the target is elsewhere.
    for (request, before) in [(wipe, 1), (moving("ssh://h/junk", "ssh://o/"), 2)] {
        let world = World::new(&nodes);
        let swap = (b"/junk/a/sub".to_vec(), before, b"/junk/a".to_vec(), b"/keep".to_vec());
        world.machine.0.lock().unwrap().swaps_above.push(swap);
        let report = world.run(request, &[], &[]);
        assert_eq!(report.errors.first().map(String::as_str), Some(SWAPPED), "{report:?}");
        assert_eq!(world.machine.data("/keep/sub/f"), b"precious");
    }
}

/// A server which leaves names with a dot out of its listings, though it
/// answers for them when asked.
struct HidesDots(Arc<Memory>);

impl Files for HidesDots {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        let mut items = self.0.list(dir)?;
        items.retain(|item| !item.name.starts_with(b"."));
        Ok(items)
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        self.0.stat(path)
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        self.0.read(path)
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        self.0.read_link(path)
    }

    fn write(&self, path: &[u8], content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        self.0.write(path, content, new)
    }

    fn make_dir(&self, path: &[u8]) -> io::Result<()> {
        self.0.make_dir(path)
    }

    fn remove(&self, path: &[u8], is_dir: bool) -> io::Result<()> {
        self.0.remove(path, is_dir)
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> io::Result<()> {
        self.0.rename(from, to, replace)
    }
}

#[test]
fn where_the_marker_cannot_be_looked_for_nothing_is_moved_between_folders() {
    // Only folders, so that no file's own test would save them.
    let nodes = [
        ("/p", Node::Folder),
        ("/p/d", Node::Folder),
        ("/p/d/e", Node::Folder),
        ("/p/d/e/last", Node::Folder),
    ];
    let world = World::new(&nodes);
    let before = world.machine.paths();
    // Onto itself, into itself, and somewhere that is in fact elsewhere.
    for dest in ["ssh://me@dot/p", "ssh://me@dot/p/d/e", "ssh://me@dot/q"] {
        world.machine.make_dir(b"/q").unwrap();
        let report = world.run(moving("ssh://dot/p/d", dest), &[], &[]);
        assert_eq!(report.errors, [UNSEEN], "{dest}");
        world.machine.remove(b"/q", true).unwrap();
        assert_eq!(world.machine.paths(), before, "{dest}");
    }

    // A copy goes ahead where the names say that it is elsewhere.
    for dest in ["ssh://me@dot/p", "ssh://me@dot/p/d/e"] {
        let report = world.run(copy("ssh://dot/p/d", dest), &[], &[]);
        assert_eq!(report.errors, [INTO_ITSELF], "{dest}");
        assert_eq!(world.machine.paths(), before, "{dest}");
    }
    world.machine.make_dir(b"/q").unwrap();
    let report = world.run(copy("ssh://dot/p/d", "ssh://me@dot/q"), &[], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(world.machine.has("/q/d/e/last"));
}

#[test]
fn a_plain_copy_asks_little_about_each_file() {
    let world = World::new(&[("/d", Node::Folder)]);
    fs::create_dir(world.path("up")).unwrap();
    for i in 0..100 {
        world.machine.0.lock().unwrap().nodes.insert(format!("/d/{i}").into(), file("x"));
        fs::write(world.path("up").join(i.to_string()), "x").unwrap();
    }
    let asked = |m: &Memory| std::mem::take(&mut m.0.lock().unwrap().asked);

    // Up: what is there, and the folder before writing and before renaming.
    let report = world.run(copy(world.path("up"), "ssh://o/"), &[], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    let up = asked(&world.other);
    assert!(up <= 310, "{up}");

    // Down: what it is, once to count it and once to copy it.
    let report = world.run(copy("ssh://h/d", world.disk.path()), &[], &[]);
    assert!(report.errors.is_empty(), "{report:?}");
    let down = asked(&world.machine);
    assert!(down <= 110, "{down}");
}
