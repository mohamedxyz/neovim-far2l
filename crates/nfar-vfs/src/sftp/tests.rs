//! Against OpenSSH's own server where it is installed, started by a stand-in
//! for `ssh`, and against a server of our own that misbehaves.

use super::*;
use crate::Place;
use crate::files::Item;
use conn::Conn;
use std::io::{self, ErrorKind, PipeReader, PipeWriter, Read, Write};
use std::thread;
use std::time::Instant;
use wire::{Fields, Packet};

fn target() -> Target {
    Target::parse("host").unwrap()
}

#[test]
fn targets_that_name_a_machine() {
    let parsed = |text: &str| Target::parse(text).map(|t| (t.destination, t.port));
    let plain = |d: &str| (d.to_string(), None);
    assert_eq!(parsed("host").unwrap(), plain("host"));
    assert_eq!(parsed("me@host.example").unwrap(), plain("me@host.example"));
    assert_eq!(parsed("a@b@host:2222").unwrap(), ("a@b@host".into(), Some(2222)));
    assert_eq!(parsed("[fe80::1%eth0]").unwrap(), plain("fe80::1%eth0"));
    assert_eq!(parsed("me@[::1]:22").unwrap(), ("me@::1".into(), Some(22)));
    let refused = [
        "",
        "-oProxyCommand=x",
        "me@-host",
        "-me@host",
        "a b",
        "a\tb",
        "a\nb",
        "@host",
        "me@",
        "host:",
        "host:0",
        "host:65536",
        "host:x",
        "::1",
        "[::1",
        "[::1]x",
        "a/b",
        "ssh://host",
        "a;b",
        "$(x)",
        "`x`",
        ".",
        "..",
    ];
    for text in refused {
        assert!(Target::parse(text).is_err(), "{text:?}");
    }
}

#[test]
fn home_paths_come_apart_again() {
    for path in [&b"/"[..], b"/home/me", b"/with space/and:colon"] {
        let address = target::address("me@[::1]:22", path).unwrap();
        let expected = Place::Machine { target: "me@[::1]:22".into(), path: path.to_vec() };
        assert_eq!(Place::of(&address), expected);
    }
}

#[test]
fn complaints_become_advice() {
    let target = Target::parse("me@host:2222").unwrap();
    let told = |complaint: &str| ssh::explain(&target, complaint, None);
    let unknown = told("Host key verification failed.");
    assert!(unknown.contains("`ssh -p 2222 me@host`") && unknown.contains("Ctrl+O"), "{unknown}");
    let changed = told("REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.");
    assert!(changed.contains("has changed"), "{changed}");
    assert!(
        told("me@host: Permission denied (publickey,password).").contains("key or an ssh agent")
    );
    assert!(told("ssh: Could not resolve hostname host: nope").contains("no machine"));
    assert!(told("ssh: connect to host h port 22: Connection refused").contains("refused"));
    assert!(told("ssh: connect to host h port 22: Connection timed out").contains("in time"));
    assert!(told("subsystem request failed on channel 0").contains("SFTP"));
    assert_eq!(told("something new"), "ssh: something new");
}

/// A server of the test's own, on a pair of pipes.
struct Fake {
    requests: PipeReader,
    answers: PipeWriter,
}

impl Fake {
    /// The next request: its type, and what follows the type.
    fn request(&mut self) -> Option<(u8, Vec<u8>)> {
        let packet = wire::read_packet(&mut self.requests).ok()?;
        Some((packet[0], packet[1..].to_vec()))
    }

    fn id(&mut self) -> u32 {
        let (_, rest) = self.request().expect("a request");
        Fields(&rest).u32().unwrap()
    }

    fn send(&mut self, packet: Packet) {
        let _ = self.answers.write_all(&packet.finish());
    }

    fn greet(&mut self) {
        self.request().expect("INIT");
        let mut hello = Packet::new(wire::VERSION);
        hello.u32(3);
        self.send(hello);
    }

    fn status(&mut self, id: u32, code: u32) {
        let mut packet = Packet::new(wire::STATUS);
        packet.u32(id).u32(code).string(b"so there").string(b"");
        self.send(packet);
    }

    fn handle(&mut self, id: u32) {
        let mut packet = Packet::new(wire::HANDLE);
        packet.u32(id).string(b"h");
        self.send(packet);
    }
}

/// Connect to a server that does what `serve` does, and then hangs up.
fn fake(silence: Duration, serve: impl FnOnce(&mut Fake) + Send + 'static) -> Result<Arc<Conn>> {
    let (requests, input) = io::pipe().unwrap();
    let (output, answers) = io::pipe().unwrap();
    thread::spawn(move || serve(&mut Fake { requests, answers }));
    let no_errors = io::empty();
    Ok(Arc::new(Conn::start(input, output, no_errors, None, &target(), silence)?))
}

fn greeted(serve: impl FnOnce(&mut Fake) + Send + 'static) -> remote::Remote {
    let conn = fake(Duration::from_secs(20), |server| {
        server.greet();
        serve(server);
    });
    remote::Remote(conn.unwrap())
}

fn refused(serve: impl FnOnce(&mut Fake) + Send + 'static) -> String {
    format!("{:#}", fake(Duration::from_millis(500), serve).err().expect("no connection"))
}

#[test]
fn a_greeting_that_is_not_sftp() {
    // Text from a login script reads as an enormous length.
    let chatty = refused(|server| {
        server.answers.write_all(b"Welcome to host!\n").unwrap();
        server.request();
        server.request();
    });
    assert!(chatty.contains("print text at login"), "{chatty}");
    let huge = refused(|server| {
        server.answers.write_all(&u32::MAX.to_be_bytes()).unwrap();
        server.request();
        server.request();
    });
    assert!(huge.contains("not SFTP"), "{huge}");
    let cut_short = refused(|server| {
        server.request();
        server.answers.write_all(&[0, 0, 0, 9, wire::VERSION, 0]).unwrap();
    });
    assert!(cut_short.contains("closed the connection"), "{cut_short}");
    let silent = refused(|server| while server.request().is_some() {});
    assert!(silent.contains("did not answer"), "{silent}");
}

#[test]
fn silence_ends_the_connection() {
    let conn = fake(Duration::from_millis(400), |server| {
        server.greet();
        while server.request().is_some() {}
    })
    .unwrap();
    let start = Instant::now();
    let error = remote::Remote(conn.clone()).stat(b"/x").unwrap_err();
    assert!(error.to_string().contains("stopped answering"), "{error}");
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(!conn.alive());
    assert_eq!(remote::Remote(conn).stat(b"/x").unwrap_err().kind(), ErrorKind::ConnectionAborted);
}

#[test]
fn dying_in_the_middle_fails_what_waits() {
    let remote = greeted(|server| {
        let id = server.id();
        server.handle(id);
        server.id();
    });
    let mut file = remote.read(b"/x").unwrap();
    let error = file.read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    assert!(file.read(&mut [0]).is_err(), "and goes on failing");
}

/// What a stat makes of one answer, given the request's number.
fn answered(answer: impl FnOnce(u32) -> Packet + Send + 'static) -> io::Error {
    let remote = greeted(|server| {
        let id = server.id();
        server.send(answer(id));
        server.request();
    });
    remote.stat(b"/x").unwrap_err()
}

#[test]
fn answers_that_make_no_sense() {
    // No body at all.
    let empty = answered(|id| {
        let mut p = Packet::new(wire::ATTRS);
        p.u32(id);
        p
    });
    assert_eq!(empty.kind(), ErrorKind::InvalidData);
    // Far more extended attributes than the packet holds.
    let endless = answered(|id| {
        let mut p = Packet::new(wire::ATTRS);
        p.u32(id).u32(0x8000_0000).u32(u32::MAX);
        p
    });
    assert_eq!(endless.kind(), ErrorKind::InvalidData);
    let wrong_type = answered(|id| {
        let mut p = Packet::new(wire::HANDLE);
        p.u32(id).u32(1000);
        p
    });
    assert_eq!(wrong_type.kind(), ErrorKind::InvalidData);
    let stranger = answered(|id| {
        let mut p = Packet::new(wire::ATTRS);
        p.u32(id + 7).u32(0);
        p
    });
    assert_eq!(stranger.kind(), ErrorKind::ConnectionAborted);
    let no_number = answered(|_| Packet::new(wire::ATTRS));
    assert_eq!(no_number.kind(), ErrorKind::ConnectionAborted);
}

fn listing(names: &'static [&[u8]], count: u32) -> io::Result<Vec<Item>> {
    let remote = greeted(move |server| {
        let id = server.id();
        server.handle(id);
        let id = server.id();
        let mut packet = Packet::new(wire::NAME);
        packet.u32(id).u32(count);
        for name in names {
            packet.string(name).string(b"").u32(0);
        }
        server.send(packet);
        while let Some((kind, rest)) = server.request() {
            let id = Fields(&rest).u32().unwrap();
            if kind == wire::READDIR {
                server.status(id, 1);
            }
        }
    });
    remote.list(b"/")
}

#[test]
fn names_that_would_leave_their_folder_are_dropped() {
    let names: &[&[u8]] = &[b".", b"..", b"../up", b"a/b", b"", b"nul\0", b"good"];
    let found = listing(names, 7).unwrap();
    assert_eq!(found.iter().map(|i| &i.name[..]).collect::<Vec<_>>(), [b"good"]);
    assert_eq!(listing(&[b"one"], u32::MAX).unwrap_err().kind(), ErrorKind::InvalidData);
    assert_eq!(listing(&[], 0).unwrap_err().kind(), ErrorKind::InvalidData);
}

/// Serve `content` as a file, never more than `most` bytes at once.
fn serving(content: Vec<u8>, most: usize) -> remote::Remote {
    greeted(move |server| {
        while let Some((kind, rest)) = server.request() {
            let mut fields = Fields(&rest);
            let id = fields.u32().unwrap();
            if kind == wire::OPEN {
                server.handle(id);
            } else if kind == wire::READ {
                fields.string().unwrap();
                let at = (fields.u64().unwrap() as usize).min(content.len());
                let length = fields.u32().unwrap() as usize;
                let piece = &content[at..content.len().min(at + length.min(most))];
                if piece.is_empty() {
                    server.status(id, 1);
                } else {
                    let mut packet = Packet::new(wire::DATA);
                    packet.u32(id).string(piece);
                    server.send(packet);
                }
            }
        }
    })
}

#[test]
fn short_reads_leave_no_gaps() {
    let content: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    for most in [1000, 32 * 1024 - 1, usize::MAX] {
        let mut read = Vec::new();
        serving(content.clone(), most).read(b"/f").unwrap().read_to_end(&mut read).unwrap();
        assert!(read == content, "{most}: {} bytes", read.len());
    }
}

#[test]
fn more_data_than_asked_for() {
    let remote = greeted(|server| {
        let id = server.id();
        server.handle(id);
        let id = server.id();
        let mut packet = Packet::new(wire::DATA);
        packet.u32(id).string(&vec![0; 64 * 1024]);
        server.send(packet);
        while server.request().is_some() {}
    });
    let error = remote.read(b"/f").unwrap().read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
}

/// Serve a replace over an existing file without posix-rename: both files are
/// there, and renames are answered by `codes` in turn until the server hangs up.
fn replacing(codes: &'static [u32]) -> remote::Remote {
    greeted(move |server| {
        let mut codes = codes.iter();
        while let Some((kind, rest)) = server.request() {
            let id = Fields(&rest).u32().unwrap();
            if kind == wire::LSTAT {
                let mut packet = Packet::new(wire::ATTRS);
                packet.u32(id).u32(0);
                server.send(packet);
            } else if kind == wire::RENAME {
                let Some(&code) = codes.next() else { return };
                server.status(id, code);
            } else {
                server.status(id, 0);
            }
        }
    })
}

#[test]
fn a_replace_that_goes_wrong_tells_where_everything_is() {
    let failed = |codes| {
        let remote = replacing(codes);
        let error = remote.rename(b"/d/temp", b"/d/conf", true).unwrap_err().to_string();
        (remote, error)
    };
    // Put back: nothing is out of place, and the temporary file may go.
    let (remote, error) = failed(&[0, 4, 0]);
    assert!(!error.contains("conf.nfar-"), "{error}");
    remote.remove(b"/d/temp", false).unwrap();
    // Neither in place nor put back.
    let (remote, error) = failed(&[0, 4, 4]);
    assert!(error.contains("/d/conf.nfar-") && error.contains("/d/temp"), "{error}");
    let kept = remote.remove(b"/d/temp", false).unwrap_err();
    assert!(kept.to_string().contains("new content"), "{kept}");
    // The line drops at each step after the first request to move.
    for codes in [&[][..], &[0], &[0, 4]] {
        let (_, error) = failed(codes);
        assert!(error.contains("/d/conf.nfar-") && error.contains("/d/temp"), "{codes:?}: {error}");
    }
}

#[cfg(unix)]
mod real;
