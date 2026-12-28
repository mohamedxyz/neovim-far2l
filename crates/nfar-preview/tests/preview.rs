use nfar_core::Preview;
use nfar_preview::Previewer;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Quick {
    previewer: Previewer,
    woken: Receiver<()>,
}

impl Quick {
    fn new() -> Self {
        let (tx, woken) = channel();
        let previewer = Previewer::new(move || _ = tx.send(()));
        Quick { previewer, woken }
    }

    /// The finished preview of `path`.
    fn of(&self, path: &Path) -> Arc<Preview> {
        self.previewer.show(path);
        let title = path.file_name().unwrap().to_string_lossy().into_owned();
        loop {
            self.woken.recv_timeout(Duration::from_secs(20)).expect("no preview");
            let now = self.previewer.current().unwrap();
            if now.title == title && !now.info.contains("counting") {
                return now;
            }
        }
    }

    /// Nothing more is coming.
    fn quiet(&self) -> bool {
        self.woken.recv_timeout(Duration::from_millis(300)).is_err()
    }
}

fn file(dir: &TempDir, name: &str, data: &[u8]) -> std::path::PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, data).unwrap();
    path
}

fn of(name: &str, data: &[u8]) -> Arc<Preview> {
    let dir = tempfile::tempdir().unwrap();
    Quick::new().of(&file(&dir, name, data))
}

#[test]
fn text() {
    let p = of("a.txt", b"one\r\n\ttwo\tx\nab\tc\x1b[2J\x7f\n\nlast");
    assert_eq!(p.title, "a.txt");
    assert_eq!(p.info, "text, 27 bytes");
    assert_eq!(p.lines, ["one", "    two x", "ab  c?[2J?", "", "last"]);
    assert!(!p.cut);
    let p = of("empty", b"");
    assert_eq!((p.info.as_str(), p.lines.len()), ("text, 0 bytes", 0));
}

#[test]
fn encodings() {
    assert_eq!(of("bom", b"\xef\xbb\xbfh\xc3\xa9").lines, ["hé"]);
    assert_eq!(of("latin", b"caf\xe9 \x85").lines, ["café ?"]);
    let text = "日本\nb";
    let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    assert_eq!(of("le", &[&[0xff, 0xfe], &le[..]].concat()).lines, ["日本", "b"]);
    assert_eq!(of("be", &[&[0xfe, 0xff], &be[..]].concat()).lines, ["日本", "b"]);
    // Half a character, or half a pair, at the end.
    of("odd", b"\xff\xfea");
    of("surrogate", b"\xff\xfe\x00\xd8");
}

#[test]
fn limits() {
    let p = of("lines", "x\n".repeat(3000).as_bytes());
    assert_eq!((p.lines.len(), p.cut), (2000, true));
    let p = of("wide", "語".repeat(600).as_bytes());
    assert_eq!((p.lines[0].chars().count(), p.cut), (500, false));
    // 256 KiB ends inside a character, which must not turn the rest into Latin-1.
    let p = of("big", "語".repeat(100_000).as_bytes());
    assert!(p.cut && p.lines[0].chars().all(|c| c == '語'));
    assert_eq!(p.info, "text, 293 KB");
}

#[test]
fn binary() {
    let p = of("a.bin", b"\x7fELF\x00\x01 ~");
    assert_eq!(p.info, "binary, 8 bytes");
    assert_eq!(p.lines, ["00000000  7f 45 4c 46 00 01 20 7e                           |.ELF.. ~|"]);
    let p = of("zeros", &[0; 10_000]);
    assert_eq!((p.lines.len(), p.cut), (256, true));
    assert!(p.lines[255].starts_with("00000ff0  00 00"));
    let p = of("doc.pdf", b"%PDF-1.7\nhello");
    assert_eq!(p.info, "PDF document, 14 bytes");
    assert!(p.lines[0].contains("|%PDF-1.7.hello|"));
}

fn png() -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    data.extend(640u32.to_be_bytes());
    data.extend(480u32.to_be_bytes());
    data
}

fn pictures() -> Vec<(&'static str, Vec<u8>)> {
    let jpeg = b"\xff\xd8\xff\xe0\x00\x04JF\xff\xff\xc2\x00\x11\x08\x01\xe0\x02\x80\x03".to_vec();
    let gif = b"GIF89a\x80\x02\xe0\x01\x00\x00\x00".to_vec();
    let riff =
        |kind: &[u8], body: &[u8]| [&b"RIFF\x00\x00\x00\x00WEBP"[..], kind, &[0; 4], body].concat();
    let lossy = riff(b"VP8 ", b"\x00\x00\x00\x9d\x01\x2a\x80\x02\xe0\x01");
    let bits = (639u32 | 479 << 14).to_le_bytes();
    let lossless = riff(b"VP8L", &[&[0x2f], &bits[..], &[0]].concat());
    let extended = riff(b"VP8X", b"\x00\x00\x00\x00\x7f\x02\x00\xdf\x01\x00");
    let mut bmp = b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00\x28\x00\x00\x00".to_vec();
    bmp.extend(640i32.to_le_bytes());
    bmp.extend((-480i32).to_le_bytes());
    vec![
        ("PNG", png()),
        ("JPEG", jpeg),
        ("GIF", gif),
        ("WebP", lossy),
        ("WebP", lossless),
        ("WebP", extended),
        ("BMP", bmp),
    ]
}

#[test]
fn image_sizes() {
    for (name, data) in pictures() {
        let p = of("picture", &data);
        let want = format!("{name} image, 640 x 480, {} bytes", data.len());
        assert_eq!(p.info, want);
        assert!(p.lines[0].starts_with("00000000  "));
    }
}

/// Cut short anywhere, or with every byte in turn replaced: never a panic.
#[test]
fn hostile_headers() {
    let dir = tempfile::tempdir().unwrap();
    let quick = Quick::new();
    let mut n = 0;
    let mut check = |data: &[u8]| {
        n += 1;
        let p = quick.of(&file(&dir, &format!("{n}"), data));
        assert_ne!(p.info, "cannot preview this", "{data:02x?}");
    };
    for (_, data) in pictures() {
        for end in 0..data.len() {
            check(&data[..end]);
        }
        for at in 0..data.len() {
            let mut bad = data.clone();
            bad[at] = 0xff;
            check(&bad);
        }
    }
    let p = of("short.png", &png()[..20]);
    assert_eq!(p.info, "PNG image, 20 bytes");
}

#[test]
fn folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(root.join("b/c")).unwrap();
    fs::create_dir(root.join("a")).unwrap();
    fs::write(root.join("z"), [0; 1000]).unwrap();
    fs::write(root.join("b/c/d"), [0; 536]).unwrap();
    let p = Quick::new().of(&root);
    assert_eq!(p.info, "3 folders, 2 files, 1.5 KB");
    let slash = std::path::MAIN_SEPARATOR;
    assert_eq!(p.lines, [format!("a{slash}"), format!("b{slash}"), "z".into()]);
    assert!(!p.cut);
    for i in 0..300 {
        fs::write(root.join("a").join(format!("{i:03}")), "").unwrap();
    }
    let p = Quick::new().of(&root.join("a"));
    assert_eq!((p.lines.len(), p.cut), (200, true));
    assert_eq!(p.lines[199], "199");
}

#[test]
fn missing() {
    let dir = tempfile::tempdir().unwrap();
    let p = Quick::new().of(&dir.path().join("gone"));
    assert!(p.info.starts_with("cannot read: "), "{}", p.info);
}

#[cfg(unix)]
#[test]
fn links_and_special_files() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let quick = Quick::new();
    file(&dir, "f", b"data");
    symlink("f", at("link")).unwrap();
    symlink("nowhere", at("broken")).unwrap();
    symlink("loop", at("loop")).unwrap();
    fs::create_dir(at("d")).unwrap();
    symlink("..", at("d/up")).unwrap();
    symlink("d", at("dirlink")).unwrap();
    let p = quick.of(&at("link"));
    assert_eq!((p.info.as_str(), &p.lines[..]), ("link to f, text, 4 bytes", &["data".into()][..]));
    assert_eq!(quick.of(&at("broken")).info, "broken link to nowhere");
    assert!(quick.of(&at("loop")).info.starts_with("link to loop, cannot read: "));
    // The link upwards is counted and not followed.
    assert_eq!(quick.of(&at("d")).info, "0 folders, 1 file, 0 bytes");
    assert_eq!(quick.of(&at("dirlink")).info, "link to d, 0 folders, 1 file, 0 bytes");

    let made = std::process::Command::new("mkfifo").arg(at("pipe")).status().unwrap();
    assert!(made.success());
    assert_eq!(quick.of(&at("pipe")).info, "named pipe");
    symlink("pipe", at("topipe")).unwrap();
    assert_eq!(quick.of(&at("topipe")).info, "link to pipe, named pipe");
    let _socket = std::os::unix::net::UnixListener::bind(at("sock")).unwrap();
    assert_eq!(quick.of(&at("sock")).info, "socket");
    assert_eq!(quick.of(Path::new("/dev/null")).info, "character device");
}

#[test]
fn rereads_only_what_changed() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(&dir, "f", b"one");
    let quick = Quick::new();
    assert!(quick.previewer.current().is_none());
    quick.of(&path);
    quick.previewer.show(&path);
    assert!(quick.quiet());
    fs::write(&path, "three").unwrap();
    assert_eq!(quick.of(&path).lines, ["three"]);
}

/// Only where the cursor comes to rest is read, and what was shown stays until then.
#[test]
fn skips_what_is_passed_over() {
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = (0..200).map(|i| file(&dir, &format!("{i}"), b"x")).collect();
    let quick = Quick::new();
    quick.of(&paths[0]);
    let started = Instant::now();
    for path in &paths[1..] {
        quick.previewer.show(path);
    }
    assert!(started.elapsed() < Duration::from_millis(40), "{:?}", started.elapsed());
    assert_eq!(quick.previewer.current().unwrap().title, "0");
    quick.woken.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(quick.previewer.current().unwrap().title, "199");
    assert!(quick.quiet());
}

#[test]
fn survives_a_panic_and_never_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (file(&dir, "a", b"1"), file(&dir, "b", b"2"));
    let calls = Arc::new(AtomicUsize::new(0));
    let (tx, woken) = channel();
    let count = calls.clone();
    let previewer = Previewer::new(move || {
        _ = tx.send(());
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("boom");
        }
        // A thread stuck here must not hold up the caller.
        std::thread::sleep(Duration::from_secs(60));
    });
    let wait = || woken.recv_timeout(Duration::from_secs(5)).unwrap();
    previewer.show(&a);
    wait();
    assert_eq!(previewer.current().unwrap().lines, ["1"]);
    previewer.show(&b);
    wait();
    let started = Instant::now();
    previewer.show(&a);
    assert_eq!(previewer.current().unwrap().lines, ["2"]);
    drop(previewer);
    assert!(started.elapsed() < Duration::from_secs(1));
}
