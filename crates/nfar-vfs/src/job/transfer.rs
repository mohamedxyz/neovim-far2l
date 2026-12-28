//! Copy and move.

use super::{
    CHANGED, Cancelled, Conflict, DEPTH, Flow, INTO_ITSELF, Job, READ_ONLY, READ_ONLY_SOURCE,
    SAME_FILE, Side, SideKind, UNPROVEN, UNSEEN, may_create, one_machine, printable, still_folder,
};
use crate::files::{Item, ItemKind, NewFile, is_plain_name, temp_beside};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
#[cfg(unix)]
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// The most read at once, so that cancelling and progress stay lively.
const CHUNK: usize = 64 * 1024;

enum Fail {
    Cancel,
    /// Where, shown, and why.
    Io(std::path::PathBuf, String),
}

impl From<Cancelled> for Fail {
    fn from(_: Cancelled) -> Self {
        Fail::Cancel
    }
}

fn fail(side: &Side, path: &[u8], why: impl ToString) -> Fail {
    Fail::Io(side.shown(path), why.to_string())
}

/// `None` asks for the target to be looked at again; `Some` says whether
/// everything under the source made it across.
type Step = Result<Option<bool>, Fail>;

/// What stays the same for every item of one transfer.
#[derive(Clone, Copy)]
struct Ends<'a> {
    mv: bool,
    from: &'a Side,
    to: &'a Side,
}

/// The source of a file being copied: counts, reports and stops when cancelled.
struct Watched<'a> {
    content: Box<dyn Read + Send>,
    job: &'a mut Job,
    start: u64,
    read: u64,
    /// The source failed, rather than the target.
    failed: Option<String>,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.job.check().map_err(|_| io::Error::other("cancelled"))?;
        let most = buf.len().min(CHUNK);
        let n = self.content.read(&mut buf[..most]).inspect_err(|e| {
            if e.kind() != ErrorKind::Interrupted {
                self.failed = Some(e.to_string());
            }
        })?;
        self.read += n as u64;
        self.job.progress.file_done = self.read;
        self.job.progress.bytes_done = self.start.saturating_add(self.read);
        self.job.tick();
        Ok(n)
    }
}

/// A temporary file, removed on drop unless it was renamed into place.
struct Temp<'a> {
    side: &'a Side,
    path: Vec<u8>,
    keep: bool,
}

impl Drop for Temp<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = self.side.files.remove(&self.path, false);
        }
    }
}

/// Whether a failed rename may just mean that copying is needed.
fn worth_copying(side: &Side, e: &io::Error) -> bool {
    match e.kind() {
        ErrorKind::CrossesDevices | ErrorKind::Unsupported => true,
        ErrorKind::NotFound | ErrorKind::PermissionDenied | ErrorKind::AlreadyExists => false,
        // Servers often say no more than "failure" for another filesystem.
        _ => side.kind == SideKind::Machine,
    }
}

/// Whether the file at `source` is the one a new file at `target` would
/// replace, which the spelling of two sides cannot tell.
enum Same {
    No,
    Yes,
    Unknown,
}

/// `temp` was just written beside `target`: if it shows up beside `source` too,
/// both are in one folder, and then only two listed names are two files.
fn same_file(
    Ends { from, to, .. }: Ends,
    source: &[u8],
    target: &[u8],
    temp: &[u8],
    existed: bool,
) -> Same {
    // Nothing is ever written into an archive.
    if from.kind == SideKind::Archive {
        return Same::No;
    }
    let folder = from.parent(source);
    match from.files.stat(&from.join(folder, to.name(temp))) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Same::No,
        Err(_) => return Same::Unknown,
        Ok(_) => {}
    }
    // Nothing was there, so it was not the source.
    if !existed {
        return Same::No;
    }
    let (old, new) = (from.name(source), to.name(target));
    let listed = from.files.list(folder).unwrap_or_default();
    let is_listed = |name| listed.iter().any(|item| item.name == name);
    if old != new && is_listed(old) && is_listed(new) { Same::No } else { Same::Yes }
}

/// Whether `name` is anywhere under `dir`, and if so whether right in it.
fn find(side: &Side, dir: &[u8], name: &[u8], depth: usize) -> io::Result<Option<bool>> {
    let items = side.files.list(dir)?;
    if items.iter().any(|item| item.name == name) {
        return Ok(Some(true));
    }
    for item in items {
        let folder = item.kind == ItemKind::Folder && is_plain_name(&item.name);
        if folder && depth < DEPTH {
            // What cannot be listed cannot be copied into either.
            let below = find(side, &side.join(dir, &item.name), name, depth + 1);
            if matches!(below, Ok(Some(_))) {
                return Ok(Some(false));
            }
        }
    }
    Ok(None)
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

/// The permission bits that the umask leaves, learnt from a folder made under
/// it: asking for the mask itself would change it for every thread.
fn allowed() -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        static ALLOWED: OnceLock<u32> = OnceLock::new();
        *ALLOWED.get_or_init(|| {
            let made = tempfile::tempdir().and_then(|dir| {
                let inner = dir.path().join("new");
                std::fs::create_dir(&inner)?;
                std::fs::metadata(inner)
            });
            // The usual mask, should that fail.
            made.map_or(0o755, |meta| meta.permissions().mode() & 0o777)
        })
    }
    #[cfg(not(unix))]
    0o777
}

fn all_folders(folders: &[(Side, Vec<u8>)]) -> io::Result<()> {
    folders.iter().rev().take(2).try_for_each(|(side, folder)| still_folder(side, folder))
}

/// `path` with links in its folders resolved, to compare places.
fn real(side: &Side, path: &[u8]) -> Vec<u8> {
    let name = side.name(path);
    let above = side.parent(path);
    if side.disk() {
        let above = crate::files::os_string(above).map(std::path::PathBuf::from);
        // The nearest part that exists, resolved, and then the rest.
        let resolved = above.ok().and_then(|above| {
            let found = above.ancestors().find_map(|a| Some((a, a.canonicalize().ok()?)))?;
            Some(found.1.join(above.strip_prefix(found.0).ok()?))
        });
        return match resolved {
            Some(dir) => side.join(dir.as_os_str().as_encoded_bytes(), name),
            None => path.to_vec(),
        };
    }
    let mut left: Vec<Vec<u8>> = path.split(|&b| b == b'/').rev().map(<[u8]>::to_vec).collect();
    let mut out: Vec<u8> = if path.starts_with(b"/") { b"/".to_vec() } else { Vec::new() };
    let mut hops = 0;
    while let Some(part) = left.pop() {
        match part.as_slice() {
            b"" | b"." => continue,
            b".." => {
                out = side.parent(&out).to_vec();
                continue;
            }
            _ => {}
        }
        let next = side.join(&out, &part);
        // The last name is the thing itself, even if it is a link.
        let link = !left.is_empty()
            && hops < 40
            && matches!(side.files.stat(&next), Ok(Item { kind: ItemKind::Link { .. }, .. }));
        match link.then(|| side.files.read_link(&next)) {
            Some(Ok(target)) => {
                hops += 1;
                if target.starts_with(b"/") {
                    out = b"/".to_vec();
                }
                left.extend(target.split(|&b| b == b'/').rev().map(<[u8]>::to_vec));
            }
            _ => out = next,
        }
    }
    out
}

/// Whether `path` is `dir` or somewhere below it.
fn within(side: &Side, path: &[u8], dir: &[u8]) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| {
        rest.is_empty()
            || dir.ends_with(b"/")
            || rest[0] == b'/'
            || side.disk() && rest[0] == std::path::MAIN_SEPARATOR as u8
    })
}

impl Job {
    pub(super) fn transfer_all(
        &mut self,
        mv: bool,
        (from, sources): (&Side, &[Vec<u8>]),
        (to, dest): (&Side, &[u8]),
        folder: bool,
    ) -> Flow {
        let first = sources.first().map(|p| from.shown(p));
        if mv && from.kind == SideKind::Archive {
            return self.refuse(first.as_ref(), READ_ONLY_SOURCE);
        }
        if to.kind == SideKind::Archive {
            return self.refuse(Some(&to.shown(dest)), READ_ONLY);
        }
        let ends = Ends { mv, from, to };
        let mut total = (0, 0);
        for source in sources {
            self.scan(from, source, &mut total, 0)?;
        }
        self.progress.files_total += total.0;
        self.progress.bytes_total = self.progress.bytes_total.saturating_add(total.1);

        // Only an answer says that there is no folder: taking a lost connection
        // for that would pour a folder's content into the destination itself.
        let into = loop {
            self.check()?;
            match to.files.stat(dest) {
                Ok(found) => {
                    let kind = found.kind;
                    break matches!(kind, ItemKind::Folder | ItemKind::Link { to_folder: true });
                }
                // A path through a file, or a name that cannot be, is one too.
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
                    ) =>
                {
                    break false;
                }
                Err(e) => {
                    if !self.error_at(to.shown(dest), e)? {
                        return Ok(());
                    }
                }
            }
        };
        let make = !into && folder;
        if make {
            while to.files.stat(dest).is_ok() {
                if !self.error_at(to.shown(dest), "the destination is not a directory")? {
                    return Ok(());
                }
            }
        } else if !into && !may_create(to, to.name(dest)) && to.files.stat(dest).is_err() {
            return self.refuse(Some(&to.shown(dest)), "not a name that can be created");
        }
        for source in sources {
            let name = from.name(source);
            if (into || make) && !may_create(to, name) {
                let why = format!("refusing the name \"{}\"", printable(name));
                self.refuse(Some(&from.shown(source)), &why)?;
                continue;
            }
            let mut target = if into || make { to.join(dest, name) } else { dest.to_vec() };
            // Not inside a source, or the check below would come too late.
            if make
                && !(one_machine(from, to) && within(to, &real(to, &target), &real(from, source)))
                && self.attempt(to, dest, || to.make_folders(dest))?.is_none()
            {
                continue;
            }
            self.top.clone_from(source);
            self.apart = None;
            self.transfer(ends, source, &mut target, 0)?;
        }
        Ok(())
    }

    fn transfer(
        &mut self,
        ends: Ends,
        source: &[u8],
        target: &mut Vec<u8>,
        depth: usize,
    ) -> Flow<bool> {
        let mut renamed = false;
        let within = self.inside.len();
        loop {
            self.check()?;
            // A step that failed may have left its folders there.
            self.leave(within);
            let step = self.step(ends, source, target, &mut renamed, depth);
            self.leave(within);
            match step {
                Ok(Some(complete)) => return Ok(complete),
                Ok(None) => {}
                Err(Fail::Cancel) => return Err(Cancelled),
                Err(Fail::Io(path, why)) => {
                    if !self.error_at(path, why)? {
                        return Ok(false);
                    }
                }
            }
        }
    }

    /// Forget the folders below the first `depth` being worked in.
    fn leave(&mut self, depth: usize) {
        if self.inside.len() > depth {
            self.inside.truncate(depth);
            self.all_seen = false;
        }
    }

    fn step(
        &mut self,
        ends: Ends,
        source: &[u8],
        target: &mut Vec<u8>,
        renamed: &mut bool,
        depth: usize,
    ) -> Step {
        let Ends { from, to, .. } = ends;
        let item = from.files.stat(source).map_err(|e| fail(from, source, e))?;
        // Of the target itself: a link there is never gone through.
        let existing = match to.files.stat(target) {
            Ok(found) => Some(found.kind),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(fail(to, target, e)),
        };
        let is_dir = item.kind == ItemKind::Folder;
        if one_machine(from, to) {
            let (a, b) = (real(from, source), real(to, target));
            if is_dir && within(to, &b, &a) {
                return Err(fail(from, source, "cannot copy or move a directory into itself"));
            }
            if a == b {
                return Err(fail(from, source, "source and target are the same file"));
            }
        }

        // Set when the user agreed to replace the target.
        let mut overwrite = false;
        if let Some(old) = existing {
            let old_dir = old == ItemKind::Folder;
            let merge = is_dir && old_dir;
            let mismatch = is_dir != old_dir;
            // A name the user typed that is also taken is asked about again.
            if *renamed || !merge {
                if mismatch && !*renamed {
                    let why = if old_dir {
                        "cannot replace a directory with a file"
                    } else {
                        "cannot replace a file with a directory"
                    };
                    return Err(fail(to, target, why));
                }
                let mine = self.wrote(to, target);
                match self.conflict((from, source), (to, target), mine)? {
                    Conflict::Overwrite if mismatch => {
                        let why = "cannot overwrite a directory with a file, or the reverse";
                        return Err(fail(to, target, why));
                    }
                    Conflict::Overwrite if merge => {}
                    Conflict::Overwrite if mine => {
                        let why = "two of the sources have this name; rename or skip one";
                        return Err(fail(to, target, why));
                    }
                    Conflict::Overwrite => overwrite = true,
                    Conflict::Skip => {
                        self.skipped += 1;
                        return Ok(Some(false));
                    }
                    Conflict::Rename(name) => {
                        let parent = to.parent(target).to_vec();
                        *target = to.join(&parent, name.as_encoded_bytes());
                        *renamed = true;
                        return Ok(None);
                    }
                }
            }
        }

        let size = if item.kind == ItemKind::File { item.size } else { 0 };
        self.begin(from.shown(source), to.shown(target), size);
        if is_dir {
            self.directory(ends, source, target, &item, existing.is_none(), depth)
        } else {
            self.leaf(ends, source, target, &item, overwrite)
        }
    }

    /// Permissions for the copy of something on the other side.
    fn mode_for(ends: Ends, item: &Item) -> Option<u32> {
        if ends.from.disk() || !ends.to.disk() {
            return item.mode;
        }
        // From elsewhere: set-id bits would mean somebody else's id here, and
        // the rest is no more than a new file of this user would get.
        item.mode.map(|m| m & (0o1000 | allowed()))
    }

    fn directory(
        &mut self,
        ends: Ends,
        source: &[u8],
        target: &[u8],
        item: &Item,
        absent: bool,
        depth: usize,
    ) -> Step {
        let Ends { mv, from, to } = ends;
        if depth >= DEPTH {
            return Err(fail(from, source, "folders are nested too deeply"));
        }
        if mv && absent && one_machine(from, to) {
            let mut inside = (0, 0);
            self.scan(from, source, &mut inside, depth)?;
            match from.files.rename(source, target, false) {
                Ok(()) => {
                    self.record(to, target, false);
                    self.progress.files_done += inside.0;
                    self.progress.bytes_done = self.progress.bytes_done.saturating_add(inside.1);
                    return Ok(Some(true));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(None),
                Err(e) if worth_copying(from, &e) => {}
                Err(e) => return Err(fail(from, source, e)),
            }
        }
        // List before creating anything, so an unreadable folder leaves no trace.
        let Some((names, mut complete)) = self.names(from, source)? else {
            return Ok(Some(false));
        };
        if absent {
            self.still_inside().map_err(|e| fail(to, target, e))?;
            match to.files.make_dir(target) {
                Ok(()) => self.record(to, target, !mv),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(None),
                Err(e) => return Err(fail(to, target, e)),
            }
        }
        // Nothing is gone into before this folder, or one above it, has been
        // shown to be elsewhere: a retry comes by here again.
        let known = self.apart.as_ref().is_some_and(|above| within(to, target, above));
        if !known {
            match self.apart(ends, source, target, absent) {
                Ok(true) => self.apart = Some(target.to_vec()),
                // Then the folders below are looked at one by one.
                Ok(false) => {}
                Err(e) => {
                    if absent {
                        let _ = to.files.remove(target, true);
                    }
                    return Err(e);
                }
            }
        }
        // The listing was of this folder only if it still is one.
        still_folder(from, source).map_err(|e| fail(from, source, e))?;
        if mv {
            self.inside.push((from.clone(), source.to_vec()));
        }
        self.inside.push((to.clone(), target.to_vec()));
        self.all_seen = false;
        for name in names {
            if !may_create(to, &name) {
                let why = format!("refusing the name \"{}\"", printable(&name));
                self.refuse(Some(&from.shown(source)), &why)?;
                complete = false;
                continue;
            }
            let child = from.join(source, &name);
            complete &= self.transfer(ends, &child, &mut to.join(target, &name), depth + 1)?;
        }
        self.still_inside().map_err(|e| fail(to, target, e))?;
        // Last, because writing the contents needs write access and bumps mtime.
        if absent && to.disk() {
            apply_dir_meta(target, Self::mode_for(ends, item), item);
        }
        if mv && complete {
            complete = loop {
                self.check()?;
                let seen = self.look_above(true).and_then(|()| still_folder(from, source));
                match seen.and_then(|()| from.files.remove(source, true)) {
                    Ok(()) => break true,
                    Err(e) => {
                        if !self.error_at(from.shown(source), e)? {
                            break false;
                        }
                    }
                }
            };
        }
        Ok(Some(complete))
    }

    /// Make sure that the folder `target` is neither `source` nor inside the
    /// source being transferred, by looking all through that for a file put
    /// into `target`. Names cannot tell: one folder may be reached in many
    /// ways. False means that nothing could be put there to look for.
    fn apart(
        &self,
        Ends { mv, from, to }: Ends,
        source: &[u8],
        target: &[u8],
        absent: bool,
    ) -> Result<bool, Fail> {
        if from.kind == SideKind::Archive {
            return Ok(true);
        }
        let path = temp_beside(to.disk(), &to.join(target, b"probe"));
        let probe = Temp { side: to, path, keep: false };
        if let Err(e) = to.files.write(&probe.path, &mut io::empty(), NewFile::default()) {
            // A folder that was there already might be the source itself,
            // and a move would then take it away.
            // Only a copy into a folder that may not be written to goes on:
            // after anything else, such as a lost connection, nothing is known.
            return match e.kind() {
                ErrorKind::PermissionDenied if !mv && !absent => Ok(false),
                _ => Err(fail(to, target, e)),
            };
        }
        // Not finding it below the source means nothing if the server leaves it
        // out of listings, as some do with names that begin with a dot.
        let listed = to.files.list(target).map_err(|e| fail(to, target, e))?;
        if !listed.iter().any(|item| item.name == to.name(&probe.path)) {
            if mv {
                return Err(fail(from, source, UNSEEN));
            }
            // Then only the names can tell, as far as they can.
            return if within(from, &real(to, target), &real(from, &self.top)) {
                Err(fail(from, source, INTO_ITSELF))
            } else {
                Ok(true)
            };
        }
        self.check()?;
        match find(from, &self.top, to.name(&probe.path), 0) {
            Ok(Some(true)) if !absent && self.top == source => Err(fail(from, source, SAME_FILE)),
            Ok(Some(_)) => Err(fail(from, source, INTO_ITSELF)),
            Ok(None) => Ok(true),
            Err(e) => Err(fail(from, source, e)),
        }
    }

    /// Anything that is not a folder to be descended into.
    fn leaf(
        &mut self,
        ends: Ends,
        source: &[u8],
        target: &[u8],
        item: &Item,
        overwrite: bool,
    ) -> Step {
        let Ends { mv, from, to } = ends;
        if item.kind == ItemKind::Other {
            return Err(fail(
                from,
                source,
                "special files (pipes, sockets, devices) are not copied",
            ));
        }
        // A link over what it leads to would leave neither.
        if overwrite && matches!(item.kind, ItemKind::Link { .. }) {
            let text = from.files.read_link(source).map_err(|e| fail(from, source, e))?;
            let aim = real(to, target);
            // From where it goes, and from where it is.
            if self.leads_to(to, &text, target, &aim)
                || one_machine(from, to) && self.leads_to(from, &text, source, &aim)
            {
                return Err(fail(from, source, SAME_FILE));
            }
        }
        if mv && one_machine(from, to) {
            // Copying looks again, as late as it can, before it writes.
            self.still_inside().map_err(|e| fail(to, target, e))?;
            match from.files.rename(source, target, overwrite) {
                Ok(()) => {
                    self.record(to, target, false);
                    self.progress.files_done += 1;
                    if item.kind == ItemKind::File {
                        self.progress.bytes_done =
                            self.progress.bytes_done.saturating_add(item.size);
                    }
                    self.tick();
                    return Ok(Some(true));
                }
                Err(e) if !overwrite && e.kind() == ErrorKind::AlreadyExists => return Ok(None),
                Err(e) if worth_copying(from, &e) => {}
                Err(e) => return Err(fail(from, source, e)),
            }
        }
        let began = SystemTime::now();
        let before = self.progress.bytes_done;
        let temp = match item.kind {
            ItemKind::Link { .. } => self.copy_link(ends, source, target),
            _ => self.copy_data(ends, source, target, item),
        };
        // What did not arrive is not counted.
        let mut temp = temp.inspect_err(|_| self.progress.bytes_done = before)?;
        self.check()?;
        // A copy where nothing was cannot have written over its source, and
        // keeps the source in any case: then there is nothing to ask.
        let same = if mv || overwrite {
            same_file(ends, source, target, &temp.path, overwrite)
        } else {
            Same::No
        };
        if matches!(same, Same::Yes) {
            return Err(fail(from, source, SAME_FILE));
        }
        self.still_inside().map_err(|e| fail(to, target, e))?;
        match to.files.rename(&temp.path, target, overwrite) {
            Ok(()) => temp.keep = true,
            Err(e) if !overwrite && e.kind() == ErrorKind::AlreadyExists => {
                self.progress.bytes_done = before;
                return Ok(None);
            }
            Err(e) => return Err(fail(to, target, e)),
        }
        self.record(to, target, !mv && !overwrite);
        self.progress.files_done += 1;
        self.tick();
        if !mv {
            return Ok(Some(true));
        }
        if matches!(same, Same::Unknown) {
            self.refuse(Some(&from.shown(source)), UNPROVEN)?;
            return Ok(Some(false));
        }
        // A size and a time to the second can stay as they were through a write.
        let fresh = item.modified.is_none_or(|t| t + Duration::from_secs(2) >= began);
        loop {
            self.check()?;
            match self.remove_source(ends, source, target, item, fresh) {
                Ok(()) => return Ok(Some(true)),
                Err(e) => {
                    if !self.error_at(from.shown(source), e)? {
                        return Ok(Some(false));
                    }
                }
            }
        }
    }

    /// Delete a source that has been copied, if it is still what was copied.
    /// `fresh` says that it may have changed without its size or time showing it.
    fn remove_source(
        &mut self,
        ends: Ends,
        source: &[u8],
        target: &[u8],
        item: &Item,
        fresh: bool,
    ) -> io::Result<()> {
        let from = ends.from;
        let now = from.files.stat(source)?;
        if (now.kind, now.size, now.modified) != (item.kind, item.size, item.modified) {
            return Err(io::Error::other(CHANGED));
        }
        if fresh {
            self.unchanged(ends, source, target, item)?;
        }
        self.look_above(false)?;
        all_folders(&self.inside)?;
        from.files.remove(source, false)
    }

    /// Read `source` again and compare it with the copy at `target`, however
    /// big: the file's own bar runs a second time.
    fn unchanged(
        &mut self,
        Ends { from, to, .. }: Ends,
        source: &[u8],
        target: &[u8],
        item: &Item,
    ) -> io::Result<()> {
        let changed = || Err(io::Error::other(CHANGED));
        if matches!(item.kind, ItemKind::Link { .. }) {
            let same = from.files.read_link(source)? == to.files.read_link(target)?;
            return if same { Ok(()) } else { changed() };
        }
        let (mut old, mut new) = (from.files.read(source)?, to.files.read(target)?);
        let (mut a, mut b) = (vec![0; CHUNK], vec![0; CHUNK]);
        self.progress.file_done = 0;
        loop {
            self.check().map_err(|_| io::Error::other("cancelled"))?;
            let n = read_full(&mut *old, &mut a)?;
            if read_full(&mut *new, &mut b)? != n || a[..n] != b[..n] {
                return changed();
            }
            if n == 0 {
                return Ok(());
            }
            self.progress.file_done += n as u64;
            self.tick();
        }
    }

    /// Whether a link at `at` saying `text` leads to `aim`, through however
    /// many other links.
    fn leads_to(&self, side: &Side, text: &[u8], at: &[u8], aim: &[u8]) -> bool {
        let (mut text, mut at) = (text.to_vec(), at.to_vec());
        for _ in 0..40 {
            let next = if text.starts_with(b"/") || side.disk() && is_absolute(&text) {
                text
            } else {
                side.join(side.parent(&at), &text)
            };
            if self.one_and_the_same(side, &real(side, &next), aim) {
                return true;
            }
            match side.files.read_link(&next) {
                Ok(further) => (text, at) = (further, next),
                Err(_) => break,
            }
        }
        false
    }

    fn copy_link<'a>(
        &mut self,
        Ends { from, to, .. }: Ends<'a>,
        source: &[u8],
        target: &[u8],
    ) -> Result<Temp<'a>, Fail> {
        let leads_to = from.files.read_link(source).map_err(|e| fail(from, source, e))?;
        loop {
            self.check()?;
            self.still_inside().map_err(|e| fail(to, target, e))?;
            let path = temp_beside(to.disk(), target);
            let mut temp = Temp { side: to, path, keep: false };
            match to.files.make_link(&temp.path, &leads_to) {
                Ok(()) => return Ok(temp),
                // Someone else's file: leave it alone.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => temp.keep = true,
                Err(e) => return Err(fail(to, target, e)),
            }
        }
    }

    /// Copy a file's content into a new temporary file beside `target`.
    fn copy_data<'a>(
        &mut self,
        ends: Ends<'a>,
        source: &[u8],
        target: &[u8],
        item: &Item,
    ) -> Result<Temp<'a>, Fail> {
        let Ends { mv, from, to } = ends;
        let new = NewFile { mode: Self::mode_for(ends, item), modified: item.modified };
        let start = self.progress.bytes_done;
        loop {
            let content = from.files.read(source).map_err(|e| fail(from, source, e))?;
            let path = temp_beside(to.disk(), target);
            let mut temp = Temp { side: to, path, keep: false };
            // As late as can be: opening the source takes its time.
            self.still_inside().map_err(|e| fail(to, target, e))?;
            let mut watched = Watched { content, job: self, start, read: 0, failed: None };
            let written = to.files.write(&temp.path, &mut watched, new);
            let (read, failed) = (watched.read, watched.failed);
            self.check()?;
            if let Some(why) = failed {
                return Err(fail(from, source, why));
            }
            match written {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists && read == 0 => {
                    temp.keep = true;
                    continue;
                }
                Err(e) => return Err(fail(to, target, e)),
            }
            if read < item.size {
                return Err(fail(from, source, "the file did not arrive whole"));
            }
            if mv {
                // The source is about to go: make sure the copy is all there.
                let arrived = to.files.stat(&temp.path).map_err(|e| fail(to, target, e))?;
                if arrived.size != read {
                    return Err(fail(to, target, "the file did not arrive whole"));
                }
                flush(to, &temp.path).map_err(|e| fail(to, target, e))?;
            }
            return Ok(temp);
        }
    }
}

fn is_absolute(path: &[u8]) -> bool {
    crate::files::os_string(path).is_ok_and(|p| std::path::Path::new(&p).is_absolute())
}

/// Force a new file on the local disk out of the cache. Other sides have no way.
fn flush(side: &Side, path: &[u8]) -> io::Result<()> {
    if !side.disk() {
        return Ok(());
    }
    let path = std::path::PathBuf::from(crate::files::os_string(path)?);
    let mut options = File::options();
    // Windows flushes only what is open for writing.
    options.read(true).write(cfg!(windows));
    match options.open(path) {
        Ok(file) => file.sync_all(),
        // A copy that may not be read or written cannot be flushed either.
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Ok(()),
        Err(e) => Err(e),
    }
}

/// Best effort: some filesystems have no permissions or times to set.
fn apply_dir_meta(path: &[u8], mode: Option<u32>, source: &Item) {
    let Ok(path) = crate::files::os_string(path).map(std::path::PathBuf::from) else { return };
    let mut options = File::options();
    options.read(true);
    // Set through the folder itself: a link put in its place is not followed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
    }
    let Ok(folder) = options.open(&path) else { return };
    if let Some(time) = source.modified {
        let _ = folder.set_modified(time);
    }
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = folder.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777));
    }
    #[cfg(not(unix))]
    let _ = mode;
}
