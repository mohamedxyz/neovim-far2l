//! `Files` over a connection.

use crate::files::{Files, Item, ItemKind, NewFile};
use crate::sftp::conn::{Conn, FSYNC, POSIX_RENAME, Pending, Reply, printable};
use crate::sftp::lock;
use crate::sftp::wire::{self, Attrs, Packet};
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Requests for one file's content that may be under way at once.
const IN_FLIGHT: usize = 32;
/// Links whose ends may be asked about at once.
const STATS_IN_FLIGHT: usize = 64;
/// Far more than any folder, far less than memory: a server could list for ever.
const MAX_ENTRIES: usize = 1_000_000;

const STATUS_OK: u32 = 0;
const STATUS_EOF: u32 = 1;

pub struct Remote(pub Arc<Conn>);

/// A file that was moved aside to make room for another, which did not get there.
pub struct Stray {
    name: Vec<u8>,
    aside: Vec<u8>,
    /// Where the other one was. It is not to be removed meanwhile.
    new: Vec<u8>,
}

/// Those of one machine, kept from one connection to the next.
pub type Strays = Arc<Mutex<Vec<Stray>>>;

/// A whole path fit for the screen.
fn shown(path: &[u8]) -> String {
    String::from_utf8_lossy(path).replace(char::is_control, "?")
}

/// The status in an answer as a result; end of file counts as a failure here.
fn status(reply: &Reply) -> io::Result<()> {
    let mut fields = reply.fields();
    let code = fields.u32()?;
    let kind = match code {
        STATUS_OK => return Ok(()),
        STATUS_EOF => ErrorKind::UnexpectedEof,
        2 => ErrorKind::NotFound,
        3 => ErrorKind::PermissionDenied,
        8 => ErrorKind::Unsupported,
        _ => ErrorKind::Other,
    };
    let said = fields.string().map(printable).unwrap_or_default();
    let said = if said.is_empty() { format!("error {code}") } else { said };
    Err(io::Error::new(kind, format!("the server said: {said}")))
}

/// The answer if it is of the `wanted` type; otherwise what went wrong.
fn expect(reply: Reply, wanted: u8) -> io::Result<Reply> {
    if reply.kind == wanted {
        return Ok(reply);
    }
    if reply.kind == wire::STATUS {
        status(&reply)?;
    }
    Err(wire::garbled())
}

/// For requests that are answered by a status alone.
fn done(reply: Reply) -> io::Result<()> {
    if reply.kind != wire::STATUS {
        return Err(wire::garbled());
    }
    status(&reply)
}

fn name_request(conn: &Conn, kind: u8, path: &[u8]) -> io::Result<Vec<u8>> {
    let reply = expect(conn.call(kind, |p| _ = p.string(path))?, wire::NAME)?;
    let mut fields = reply.fields();
    if fields.u32()? != 1 {
        return Err(wire::garbled());
    }
    Ok(fields.string()?.to_vec())
}

pub fn real_path(conn: &Conn, path: &[u8]) -> io::Result<Vec<u8>> {
    let real = name_request(conn, wire::REALPATH, path)?;
    if !real.starts_with(b"/") || real.contains(&0) {
        return Err(wire::garbled());
    }
    Ok(real)
}

/// An open file or folder, closed when dropped.
struct Handle {
    conn: Arc<Conn>,
    id: Vec<u8>,
    open: bool,
}

impl Handle {
    fn new(conn: &Arc<Conn>, kind: u8, body: impl FnOnce(&mut Packet)) -> io::Result<Handle> {
        let reply = expect(conn.call(kind, body)?, wire::HANDLE)?;
        let id = reply.fields().string()?.to_vec();
        Ok(Handle { conn: conn.clone(), id, open: true })
    }

    /// Close and hear whether all went well.
    fn close(mut self) -> io::Result<()> {
        self.open = false;
        done(self.conn.call(wire::CLOSE, |p| _ = p.string(&self.id))?)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.open {
            // Nothing to do about a failure, so no need to wait.
            let _ = self.conn.send(wire::CLOSE, |p| _ = p.string(&self.id));
        }
    }
}

fn item(name: &[u8], attrs: &Attrs, longname: &[u8]) -> Item {
    let kind = match attrs.mode.unwrap_or(0) & 0o170000 {
        _ if is_folder(attrs) => ItemKind::Folder,
        0o120000 => ItemKind::Link { to_folder: false },
        0o100000 | 0 => ItemKind::File,
        _ => ItemKind::Other,
    };
    let (owner, group) = owners(longname).unwrap_or_else(|| match attrs.owner {
        Some((user, group)) => (user.to_string(), group.to_string()),
        None => Default::default(),
    });
    let modified = attrs.times.map(|(_, t)| UNIX_EPOCH + Duration::from_secs(t.into()));
    Item {
        name: name.to_vec(),
        kind,
        size: attrs.size.unwrap_or(0),
        modified,
        mode: attrs.mode.map(|m| m & 0o7777),
        owner,
        group,
    }
}

fn is_folder(attrs: &Attrs) -> bool {
    attrs.mode.is_some_and(|m| m & 0o170000 == 0o040000)
}

/// The names in an `ls -l` line, which is what OpenSSH sends as the long name:
/// `-rw-r--r--    1 user     group   ...`.
fn owners(longname: &[u8]) -> Option<(String, String)> {
    let line = String::from_utf8_lossy(longname);
    let mut words = line.split_whitespace();
    let (mode, links) = (words.next()?, words.next()?);
    let listing = mode.len() >= 10 && links.bytes().all(|b| b.is_ascii_digit());
    let (user, group) = (words.next()?, words.next()?);
    let clean = |name: &str| printable(name.as_bytes());
    listing.then(|| (clean(user), clean(group)))
}

/// A name that stays in its folder when joined to a path.
fn safe(name: &[u8]) -> bool {
    !matches!(name, b"" | b"." | b"..") && !name.iter().any(|&b| b == b'/' || b == 0)
}

fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    let slash: &[u8] = if folder.ends_with(b"/") { b"" } else { b"/" };
    [folder, slash, name].concat()
}

fn seconds(time: SystemTime) -> Option<u32> {
    time.duration_since(UNIX_EPOCH).ok()?.as_secs().try_into().ok()
}

impl Remote {
    fn conn(&self) -> &Conn {
        &self.0
    }

    fn attrs(&self, kind: u8, path: &[u8]) -> io::Result<Attrs> {
        let reply = expect(self.conn().call(kind, |p| _ = p.string(path))?, wire::ATTRS)?;
        reply.fields().attrs()
    }

    /// Mark the links that lead to folders, asking about many at once.
    fn follow(&self, dir: &[u8], items: &mut [Item]) -> io::Result<()> {
        let conn = self.conn();
        let mut asked: VecDeque<(&mut Item, Pending)> = VecDeque::new();
        let answer = |(item, pending): (&mut Item, Pending)| -> io::Result<()> {
            let reply = conn.wait(pending)?;
            // A link that leads nowhere is answered with an error.
            if reply.kind == wire::ATTRS {
                let to_folder = is_folder(&reply.fields().attrs()?);
                item.kind = ItemKind::Link { to_folder };
            }
            Ok(())
        };
        for item in items.iter_mut().filter(|i| matches!(i.kind, ItemKind::Link { .. })) {
            let path = join(dir, &item.name);
            let pending = conn.send(wire::STAT, |p| _ = p.string(&path))?;
            asked.push_back((item, pending));
            if asked.len() >= STATS_IN_FLIGHT {
                asked.pop_front().map_or(Ok(()), answer)?;
            }
        }
        asked.into_iter().try_for_each(answer)
    }

    /// Fill an open file from `content` with several writes under way.
    fn fill(&self, file: &Handle, content: &mut dyn Read) -> io::Result<()> {
        let conn = self.conn();
        let mut chunk = vec![0; conn.write_chunk as usize];
        let mut sent = VecDeque::new();
        let mut offset = 0;
        loop {
            let n = read_full(content, &mut chunk)?;
            if n == 0 {
                break;
            }
            sent.push_back(conn.send(wire::WRITE, |p| {
                p.string(&file.id).u64(offset).string(&chunk[..n]);
            })?);
            offset += n as u64;
            if sent.len() >= IN_FLIGHT {
                sent.pop_front().map_or(Ok(()), |w| done(conn.wait(w)?))?;
            }
        }
        sent.into_iter().try_for_each(|w| done(conn.wait(w)?))
    }

    fn finish(&self, file: Handle, content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        let conn = self.conn();
        self.fill(&file, content)?;
        if conn.has(FSYNC) {
            done(conn.call(wire::EXTENDED, |p| {
                p.string(FSYNC.as_bytes()).string(&file.id);
            })?)?;
        }
        // After the writing, which would move the time on.
        let attrs = Attrs {
            mode: new.mode.map(|m| m & 0o7777),
            times: new.modified.and_then(seconds).map(|t| (t, t)),
            ..Attrs::default()
        };
        // As far as possible: some file systems keep neither.
        conn.call(wire::FSETSTAT, |p| {
            p.string(&file.id).attrs(&attrs);
        })?;
        file.close()
    }

    /// SFTP 3 has one vague failure for everything; say when the cause is that
    /// something is there already.
    fn or_taken(&self, path: &[u8], result: io::Result<()>) -> io::Result<()> {
        result.map_err(|e| match e.kind() {
            ErrorKind::Other if self.attrs(wire::LSTAT, path).is_ok() => taken(),
            _ => e,
        })
    }

    fn set_attrs(&self, path: &[u8], attrs: &Attrs) -> io::Result<()> {
        done(self.conn().call(wire::SETSTAT, |p| {
            p.string(path).attrs(attrs);
        })?)
    }

    fn plain_rename(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        done(self.conn().call(wire::RENAME, |p| {
            p.string(from).string(to);
        })?)
    }

    /// Replace `to` where the server can't do it in one step: it is moved aside
    /// first, so that nothing is lost if the rename then fails.
    fn rename_over(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        self.attrs(wire::LSTAT, from)?;
        if from == to {
            return Ok(());
        }
        // A folder is not to be moved aside: nothing may replace one that is in use.
        let in_the_way = self.attrs(wire::LSTAT, to).is_ok_and(|a| !is_folder(&a));
        if !in_the_way {
            return self.plain_rename(from, to);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let aside = [to, format!(".nfar-{}", now.as_nanos()).as_bytes()].concat();
        if let Err(e) = self.plain_rename(to, &aside) {
            // Without an answer it may have been done all the same.
            return Err(if self.conn().alive() { e } else { self.strand(e, from, to, aside) });
        }
        let Err(e) = self.plain_rename(from, to) else {
            // The new file is in place, so a leftover is no failure.
            let _ = self.remove(&aside, false);
            return Ok(());
        };
        match self.plain_rename(&aside, to) {
            Ok(()) => Err(e),
            Err(_) => Err(self.strand(e, from, to, aside)),
        }
    }

    /// Remember the file, to put it back later, and say where everything is.
    pub fn strand(&self, error: io::Error, new: &[u8], name: &[u8], aside: Vec<u8>) -> io::Error {
        let (old, to, from) = (shown(&aside), shown(name), shown(new));
        let whereabouts = if self.conn().alive() {
            format!("The old content of {to} is now in {old}, the new content in {from}.")
        } else {
            format!(
                "The connection broke while {to} was being replaced. The old content is in \
                 {old} or still under that name, the new content in {from} or already there."
            )
        };
        let stray = Stray { name: name.to_vec(), aside, new: new.to_vec() };
        lock(&self.0.strays).push(stray);
        io::Error::new(error.kind(), format!("{error}. {whereabouts}"))
    }

    /// Give back their names to the files that are still aside, where nothing
    /// else has taken the name.
    pub fn put_back(&self) {
        lock(&self.0.strays).retain(|stray| match self.attrs(wire::LSTAT, &stray.name) {
            Ok(_) => false,
            Err(e) if e.kind() == ErrorKind::NotFound => self
                .plain_rename(&stray.aside, &stray.name)
                .is_err_and(|e| e.kind() != ErrorKind::NotFound),
            Err(_) => true,
        });
    }
}

fn taken() -> io::Error {
    io::Error::new(ErrorKind::AlreadyExists, "there is something of that name already")
}

/// Fill `buf`, stopping short only at the end.
fn read_full(from: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match from.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

impl Files for Remote {
    fn list(&self, dir: &[u8]) -> io::Result<Vec<Item>> {
        let folder = Handle::new(&self.0, wire::OPENDIR, |p| _ = p.string(dir))?;
        let mut items = Vec::new();
        loop {
            let reply = self.conn().call(wire::READDIR, |p| _ = p.string(&folder.id))?;
            if reply.kind == wire::STATUS && reply.fields().u32()? == STATUS_EOF {
                break;
            }
            let reply = expect(reply, wire::NAME)?;
            let mut fields = reply.fields();
            let count = fields.u32()?;
            // None at all, but no end either, would go round for ever.
            if count == 0 || items.len() > MAX_ENTRIES {
                return Err(wire::garbled());
            }
            for _ in 0..count {
                let (name, longname) = (fields.string()?, fields.string()?);
                let attrs = fields.attrs()?;
                if safe(name) {
                    items.push(item(name, &attrs, longname));
                }
            }
        }
        self.follow(dir, &mut items)?;
        Ok(items)
    }

    fn stat(&self, path: &[u8]) -> io::Result<Item> {
        let attrs = self.attrs(wire::LSTAT, path)?;
        let name = path.rsplit(|&b| b == b'/').find(|n| !n.is_empty()).unwrap_or_default();
        let mut found = item(name, &attrs, b"");
        if matches!(found.kind, ItemKind::Link { .. }) {
            // A link that leads nowhere is answered with an error.
            let to_folder = self.attrs(wire::STAT, path).is_ok_and(|a| is_folder(&a));
            found.kind = ItemKind::Link { to_folder };
        }
        Ok(found)
    }

    fn read(&self, path: &[u8]) -> io::Result<Box<dyn Read + Send>> {
        let file = Handle::new(&self.0, wire::OPEN, |p| {
            p.string(path).u32(wire::OPEN_READ).attrs(&Attrs::default());
        })?;
        Ok(Box::new(Download::new(file)))
    }

    fn read_link(&self, path: &[u8]) -> io::Result<Vec<u8>> {
        name_request(self.conn(), wire::READLINK, path)
    }

    fn write(&self, path: &[u8], content: &mut dyn Read, new: NewFile) -> io::Result<()> {
        let flags = wire::OPEN_WRITE | wire::OPEN_CREATE | wire::OPEN_EXCLUSIVE;
        // Never more open than it will be, also while it fills.
        let attrs = Attrs { mode: new.mode.map(|m| m & 0o777), ..Attrs::default() };
        let opened = Handle::new(&self.0, wire::OPEN, |p| {
            p.string(path).u32(flags).attrs(&attrs);
        });
        let file = match opened {
            Ok(file) => file,
            // Not ours, so there is nothing to clean up.
            Err(e) => return self.or_taken(path, Err(e)),
        };
        self.finish(file, content, new).inspect_err(|_| {
            let _ = self.remove(path, false);
        })
    }

    fn make_dir(&self, path: &[u8]) -> io::Result<()> {
        let reply = self.conn().call(wire::MKDIR, |p| {
            p.string(path).attrs(&Attrs::default());
        })?;
        self.or_taken(path, done(reply))
    }

    fn make_link(&self, path: &[u8], target: &[u8]) -> io::Result<()> {
        // OpenSSH takes these the other way round from the draft, and as it
        // is the server nearly everywhere, others follow it.
        let reply = self.conn().call(wire::SYMLINK, |p| {
            p.string(target).string(path);
        })?;
        self.or_taken(path, done(reply))
    }

    fn remove(&self, path: &[u8], is_dir: bool) -> io::Result<()> {
        if lock(&self.0.strays).iter().any(|s| s.new == path) {
            let why = "kept, as it holds the new content of a file that could not be replaced";
            return Err(io::Error::other(why));
        }
        let kind = if is_dir { wire::RMDIR } else { wire::REMOVE };
        done(self.conn().call(kind, |p| _ = p.string(path))?)
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> io::Result<()> {
        if !replace {
            // Not every server refuses to replace, so look first.
            if self.attrs(wire::LSTAT, to).is_ok() {
                return Err(taken());
            }
            return self.or_taken(to, self.plain_rename(from, to));
        }
        if !self.conn().has(POSIX_RENAME) {
            return self.rename_over(from, to);
        }
        done(self.conn().call(wire::EXTENDED, |p| {
            p.string(POSIX_RENAME.as_bytes()).string(from).string(to);
        })?)
    }

    fn may_write(&self, path: &[u8]) -> io::Result<()> {
        Handle::new(&self.0, wire::OPEN, |p| {
            p.string(path).u32(wire::OPEN_WRITE).attrs(&Attrs::default());
        })?
        .close()
    }

    fn set_owner(&self, path: &[u8], like: &Item) -> io::Result<()> {
        let (Ok(user), Ok(group)) = (like.owner.parse(), like.group.parse()) else {
            return Err(ErrorKind::Unsupported.into());
        };
        self.set_attrs(path, &Attrs { owner: Some((user, group)), ..Attrs::default() })?;
        // Changing the owner drops the set-id bits, so the mode comes after.
        self.set_attrs(path, &Attrs { mode: like.mode, ..Attrs::default() })
    }
}

/// A file being read, with requests sent ahead of what has been asked for.
struct Download {
    file: Handle,
    /// Requests under way, in the order of the file: offset, length, answer.
    asked: VecDeque<(u64, u32, Pending)>,
    /// Where the next request starts.
    next: u64,
    /// How many to have under way; it grows, so that small files cost little.
    window: usize,
    /// What has arrived and not been taken, from `taken` on.
    ready: Vec<u8>,
    taken: usize,
    ended: bool,
    /// After an error the pieces are out of step, so every later read fails too.
    failed: Option<ErrorKind>,
}

impl Download {
    fn new(file: Handle) -> Self {
        Download {
            file,
            asked: VecDeque::new(),
            next: 0,
            window: 1,
            ready: Vec::new(),
            taken: 0,
            ended: false,
            failed: None,
        }
    }

    fn ask(&self, offset: u64, length: u32) -> io::Result<(u64, u32, Pending)> {
        let pending = self.file.conn.send(wire::READ, |p| {
            p.string(&self.file.id).u64(offset).u32(length);
        })?;
        Ok((offset, length, pending))
    }

    /// Take the next piece of the file into `ready`.
    fn fetch(&mut self) -> io::Result<()> {
        let chunk = self.file.conn.read_chunk;
        while self.asked.len() < self.window {
            let request = self.ask(self.next, chunk)?;
            self.asked.push_back(request);
            self.next += u64::from(chunk);
        }
        let Some((offset, length, pending)) = self.asked.pop_front() else {
            return Ok(());
        };
        let reply = self.file.conn.wait(pending)?;
        if reply.kind == wire::STATUS && reply.fields().u32()? == STATUS_EOF {
            self.ended = true;
            return Ok(());
        }
        let reply = expect(reply, wire::DATA)?;
        let data = reply.fields().string()?;
        let got = data.len() as u32;
        if got == 0 || got > length {
            return Err(wire::garbled());
        }
        self.ready.clear();
        self.ready.extend_from_slice(data);
        self.taken = 0;
        if got < length {
            // The rest of this piece comes before what is already on its way.
            let rest = self.ask(offset + u64::from(got), length - got)?;
            self.asked.push_front(rest);
        } else {
            self.window = (self.window * 2).min(IN_FLIGHT);
        }
        Ok(())
    }
}

impl Read for Download {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(kind) = self.failed {
            return Err(io::Error::new(kind, "reading this file has failed already"));
        }
        if self.taken == self.ready.len() && !self.ended {
            self.fetch().inspect_err(|e| self.failed = Some(e.kind()))?;
        }
        let left = &self.ready[self.taken..];
        let n = left.len().min(buf.len());
        buf[..n].copy_from_slice(&left[..n]);
        self.taken += n;
        Ok(n)
    }
}
