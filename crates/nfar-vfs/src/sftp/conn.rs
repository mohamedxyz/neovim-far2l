//! One connection, shared by threads: each request has a number, and a reader
//! thread hands every answer to whoever asked.

use crate::sftp::lock;
use crate::sftp::remote::Strays;
use crate::sftp::ssh;
use crate::sftp::target::Target;
use crate::sftp::wire::{self, Fields, Packet};
use anyhow::{Result, bail};
use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How much is moved by one request, unless the server wants less.
const CHUNK: u32 = 32 * 1024;
/// How much of what `ssh` complained about is kept.
const COMPLAINT: usize = 2048;
/// How long to wait for the rest of a complaint. Something `ssh` has left
/// running may hold the pipe open for ever.
const LAST_WORDS: Duration = Duration::from_millis(500);
/// How long `ssh` gets to leave on its own.
const GRACE: Duration = Duration::from_secs(1);

pub const POSIX_RENAME: &str = "posix-rename@openssh.com";
pub const FSYNC: &str = "fsync@openssh.com";
const LIMITS: &str = "limits@openssh.com";

/// An answer: the packet's type and what follows the request's number.
pub struct Reply {
    pub kind: u8,
    packet: Vec<u8>,
}

impl Reply {
    pub fn fields(&self) -> Fields<'_> {
        Fields(self.packet.get(5..).unwrap_or_default())
    }
}

/// A request that has not been answered yet.
pub struct Pending {
    answer: Receiver<Reply>,
    sent: Instant,
}

#[derive(Default)]
struct Waiting {
    next: u32,
    requests: HashMap<u32, Sender<Reply>>,
    /// Why the connection is over, once it is.
    dead: Option<String>,
}

struct Shared {
    waiting: Mutex<Waiting>,
    /// When the server was last heard from.
    heard: Mutex<Instant>,
    /// The `ssh` behind the pipes; tests have none.
    child: Mutex<Option<Child>>,
}

impl Shared {
    /// Fail everything that waits, and what is asked from now on.
    fn die(&self, why: &str) {
        let mut waiting = lock(&self.waiting);
        waiting.dead.get_or_insert_with(|| why.to_owned());
        waiting.requests.clear();
        drop(waiting);
        if let Some(child) = lock(&self.child).as_mut() {
            let _ = child.kill();
        }
    }

    fn error(&self) -> io::Error {
        let why = lock(&self.waiting).dead.clone();
        let why = why.unwrap_or_else(|| "the connection was lost".to_owned());
        io::Error::new(ErrorKind::ConnectionAborted, why)
    }
}

pub struct Conn {
    shared: Arc<Shared>,
    /// Packets for the writing thread, so that asking never blocks on a pipe.
    packets: Sender<Vec<u8>>,
    silence: Duration,
    extensions: Vec<Vec<u8>>,
    pub read_chunk: u32,
    pub write_chunk: u32,
    /// What earlier connections to this machine left aside, and this one may.
    pub strays: Strays,
}

impl Conn {
    /// Take over a fresh `ssh` and greet the server behind it.
    pub fn open(mut child: Child, target: &Target, silence: Duration) -> Result<Conn> {
        let (Some(input), Some(output), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            bail!("ssh was started without pipes");
        };
        Conn::start(input, output, errors, Some(child), target, silence)
    }

    /// Greet a server that reads `input` and writes `output`.
    pub fn start(
        mut input: impl Write + Send + 'static,
        output: impl Read + Send + 'static,
        errors: impl Read + Send + 'static,
        child: Option<Child>,
        target: &Target,
        silence: Duration,
    ) -> Result<Conn> {
        let shared = Arc::new(Shared {
            waiting: Mutex::default(),
            heard: Mutex::new(Instant::now()),
            child: Mutex::new(child),
        });
        let (packets, to_write) = mpsc::channel::<Vec<u8>>();
        // Ends, closing ssh's input, when the connection is dropped. A failed
        // write needs no word: the reader sees ssh go.
        thread::spawn(move || {
            to_write.iter().try_for_each(|packet| input.write_all(&packet)).ok();
        });
        let mut conn = Conn {
            shared,
            packets,
            silence,
            extensions: Vec::new(),
            read_chunk: CHUNK,
            write_chunk: CHUNK,
            strays: Strays::default(),
        };

        let mut hello = Packet::new(wire::INIT);
        hello.u32(3);
        let _ = conn.packets.send(hello.finish());
        let (greeting, greeted) = mpsc::channel();
        conn.listen(output, errors, target.clone(), greeting);
        match greeted.recv_timeout(silence) {
            Ok(extensions) => conn.extensions = extensions,
            Err(RecvTimeoutError::Timeout) => {
                conn.shared.die(&format!("{} did not answer in time.", target.destination));
                return Err(conn.shared.error().into());
            }
            Err(RecvTimeoutError::Disconnected) => return Err(conn.shared.error().into()),
        }
        if conn.has(LIMITS) {
            conn.learn_limits()?;
        }
        Ok(conn)
    }

    /// Start the threads that read what `ssh` sends.
    fn listen(
        &self,
        output: impl Read + Send + 'static,
        errors: impl Read + Send + 'static,
        target: Target,
        greeting: Sender<Vec<Vec<u8>>>,
    ) {
        let complaint = Complaint::collect(errors);
        let shared = self.shared.clone();
        thread::spawn(move || {
            let mut output = Heard { from: output, shared: &shared };
            let why = match route(&mut output, &shared, &greeting) {
                Err(e) if e.kind() == ErrorKind::InvalidData => format!(
                    "{} sent something that is not SFTP. Does its shell print text at login?",
                    target.destination
                ),
                // The pipe has closed: ssh is leaving, and may have said why.
                _ => {
                    let said = complaint.take();
                    let status = leave(&shared.child, GRACE);
                    ssh::explain(&target, &said, status)
                }
            };
            shared.die(&why);
            // `greeting` goes only now, so that whoever waits for it can tell why.
        });
    }

    fn learn_limits(&mut self) -> Result<()> {
        let reply = self.call(wire::EXTENDED, |p| _ = p.string(LIMITS.as_bytes()))?;
        if reply.kind == wire::EXTENDED_REPLY {
            let mut fields = reply.fields();
            let _packet = fields.u64()?;
            let limit = |n: u64| match u32::try_from(n) {
                Ok(0) | Err(_) => CHUNK,
                Ok(n) => n.min(CHUNK),
            };
            self.read_chunk = limit(fields.u64()?);
            self.write_chunk = limit(fields.u64()?);
        }
        Ok(())
    }

    pub fn alive(&self) -> bool {
        lock(&self.shared.waiting).dead.is_none()
    }

    #[cfg(all(test, unix))]
    pub fn forget_extensions(&mut self) {
        self.extensions.clear();
    }

    pub fn has(&self, extension: &str) -> bool {
        self.extensions.iter().any(|e| e == extension.as_bytes())
    }

    /// Send a request of this `kind`; `body` fills in what follows its number.
    pub fn send(&self, kind: u8, body: impl FnOnce(&mut Packet)) -> io::Result<Pending> {
        let (tx, answer) = mpsc::channel();
        let mut waiting = lock(&self.shared.waiting);
        if waiting.dead.is_some() {
            drop(waiting);
            return Err(self.shared.error());
        }
        // Numbers come round again only after four thousand million requests.
        waiting.next = waiting.next.wrapping_add(1);
        let id = waiting.next;
        waiting.requests.insert(id, tx);
        drop(waiting);
        let mut packet = Packet::new(kind);
        packet.u32(id);
        body(&mut packet);
        let sent = Instant::now();
        self.packets.send(packet.finish()).map_err(|_| self.shared.error())?;
        Ok(Pending { answer, sent })
    }

    /// Wait for the answer, as long as the server says anything at all.
    pub fn wait(&self, pending: Pending) -> io::Result<Reply> {
        let tick = (self.silence / 4).min(Duration::from_secs(1));
        loop {
            match pending.answer.recv_timeout(tick) {
                Ok(reply) => return Ok(reply),
                Err(RecvTimeoutError::Disconnected) => return Err(self.shared.error()),
                Err(RecvTimeoutError::Timeout) => {
                    let heard = *lock(&self.shared.heard);
                    if heard.max(pending.sent).elapsed() > self.silence {
                        self.shared.die("The server stopped answering.");
                    }
                }
            }
        }
    }

    pub fn call(&self, kind: u8, body: impl FnOnce(&mut Packet)) -> io::Result<Reply> {
        self.wait(self.send(kind, body)?)
    }
}

/// Closes `ssh`'s input, by dropping `packets`, and sees to it that it ends.
impl Drop for Conn {
    fn drop(&mut self) {
        let shared = self.shared.clone();
        thread::spawn(move || leave(&shared.child, GRACE));
    }
}

/// Wait a while for `ssh` to end, and then make it.
fn leave(child: &Mutex<Option<Child>>, grace: Duration) -> Option<ExitStatus> {
    let start = Instant::now();
    loop {
        let mut guard = lock(child);
        let child = guard.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if start.elapsed() < grace => {}
            _ => {
                let _ = child.kill();
                return child.wait().ok();
            }
        }
        drop(guard);
        thread::sleep(Duration::from_millis(10));
    }
}

/// Notes the time whenever anything arrives: a large packet on a slow line is
/// not silence.
struct Heard<'a, R> {
    from: R,
    shared: &'a Shared,
}

impl<R: Read> Read for Heard<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(buf)?;
        *lock(&self.shared.heard) = Instant::now();
        Ok(n)
    }
}

/// Take the greeting, then pass answers on until the pipe ends or garbles.
fn route(
    output: &mut impl Read,
    shared: &Shared,
    greeting: &Sender<Vec<Vec<u8>>>,
) -> io::Result<()> {
    let hello = wire::read_packet(output)?;
    let mut fields = Fields(&hello[1..]);
    if hello[0] != wire::VERSION || fields.u32()? < 3 {
        return Err(wire::garbled());
    }
    let mut extensions = Vec::new();
    while !fields.0.is_empty() {
        extensions.push(fields.string()?.to_vec());
        fields.string()?;
    }
    let _ = greeting.send(extensions);
    loop {
        let packet = wire::read_packet(output)?;
        let id = Fields(&packet[1..]).u32()?;
        let asker = lock(&shared.waiting).requests.remove(&id);
        // An answer to nothing: the two sides have lost step.
        let asker = asker.ok_or_else(wire::garbled)?;
        // Whoever gave up on the answer is no longer listening.
        let _ = asker.send(Reply { kind: packet[0], packet });
    }
}

/// The last of what `ssh` writes to its error stream.
struct Complaint {
    kept: Arc<Mutex<Vec<u8>>>,
    /// Disconnects when the stream closes.
    closed: Receiver<()>,
}

impl Complaint {
    fn collect(mut errors: impl Read + Send + 'static) -> Complaint {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let (open, closed) = mpsc::channel::<()>();
        let filling = kept.clone();
        thread::spawn(move || {
            let _open = open;
            let mut buf = [0; 1024];
            while let Ok(n @ 1..) = errors.read(&mut buf) {
                let mut kept = lock(&filling);
                kept.extend_from_slice(&buf[..n]);
                let excess = kept.len().saturating_sub(COMPLAINT);
                kept.drain(..excess);
            }
        });
        Complaint { kept, closed }
    }

    fn take(&self) -> String {
        let _ = self.closed.recv_timeout(LAST_WORDS);
        printable(&lock(&self.kept))
    }
}

/// Text from the other side, fit for the screen: its last few lines.
pub fn printable(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.chars().filter(|c| !c.is_control()).take(200).collect::<String>())
        .filter(|l| !l.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(3)..].join("\n")
}
