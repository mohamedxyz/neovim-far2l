//! The tar stream inside a compressed file, and reading parts of it without
//! starting from the beginning every time.

use super::lock;
use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, TryLockError};

/// Decompressors kept where the last reads left them.
const SPARE: usize = 2;
/// Reads that had to start over before the whole stream is unpacked to disk.
const RESTARTS: u32 = 2;
/// Nothing bigger is unpacked to the temporary folder.
const SPOOL_LIMIT: u64 = 512 << 20;
/// The most memory a decompressor may ask for.
const MEMORY_LIMIT: u64 = 256 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Plain,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

pub type Stream = Box<dyn Read + Send>;

pub fn decoder(codec: Codec, input: impl Read + Send + 'static) -> Stream {
    let input = BufReader::with_capacity(1 << 16, input);
    match codec {
        Codec::Plain => Box::new(input),
        Codec::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(input)),
        Codec::Bzip2 => Box::new(bzip2::bufread::MultiBzDecoder::new(input)),
        Codec::Xz => {
            Box::new(lzma_rust2::XzReader::new_mem_limit(input, true, (MEMORY_LIMIT >> 10) as u32))
        }
        Codec::Zstd => Box::new(Zstd::new(input)),
    }
}

/// Every frame of a zstd file, one after another.
struct Zstd<R> {
    input: R,
    frame: ruzstd::decoding::FrameDecoder,
    inside: bool,
}

impl<R: BufRead> Zstd<R> {
    fn new(input: R) -> Self {
        Zstd { input, frame: ruzstd::decoding::FrameDecoder::new(), inside: false }
    }

    fn skip(&mut self, length: u32) -> io::Result<()> {
        let skipped = io::copy(&mut self.input.by_ref().take(length.into()), &mut io::sink())?;
        if skipped < length.into() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

fn damaged(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, format!("damaged zstd data: {error}"))
}

impl<R: BufRead> Read for Zstd<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use ruzstd::decoding::BlockDecodingStrategy;
        use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
        loop {
            if self.inside {
                if self.frame.can_collect() > 0 {
                    return self.frame.read(buffer);
                }
                if !self.frame.is_finished() {
                    self.frame
                        .decode_blocks(&mut self.input, BlockDecodingStrategy::UptoBlocks(1))
                        .map_err(damaged)?;
                    continue;
                }
                self.inside = false;
            }
            if self.input.fill_buf()?.is_empty() {
                return Ok(0);
            }
            match self.frame.reset(&mut self.input) {
                Ok(()) => self.inside = true,
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => self.skip(length)?,
                Err(e) => return Err(damaged(e)),
            }
        }
    }
}

/// What the table of contents is read from: a tar stream that can pass over
/// content.
pub enum Scan {
    /// An uncompressed tar is skipped through, not read.
    Plain(BufReader<File>, u64),
    Packed(Stream),
}

pub fn scan(file: &Path, codec: Codec) -> io::Result<Scan> {
    let input = File::open(file)?;
    Ok(if codec == Codec::Plain {
        let size = input.metadata()?.len();
        Scan::Plain(BufReader::new(input), size)
    } else {
        Scan::Packed(decoder(codec, input))
    })
}

impl Read for Scan {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Scan::Plain(input, _) => input.read(buffer),
            Scan::Packed(input) => input.read(buffer),
        }
    }
}

impl Scan {
    /// Pass over `length` bytes, all of which must be there.
    pub fn skip(&mut self, length: u64) -> io::Result<()> {
        let there = match self {
            Scan::Plain(input, size) => {
                let by = i64::try_from(length).map_err(|_| ErrorKind::UnexpectedEof)?;
                input.seek_relative(by)?;
                input.stream_position()? <= *size
            }
            Scan::Packed(input) => io::copy(&mut input.take(length), &mut io::sink())? == length,
        };
        if there { Ok(()) } else { Err(ErrorKind::UnexpectedEof.into()) }
    }
}

#[derive(Default)]
struct Pool {
    /// Decompressors and how far into the stream each is.
    spare: Vec<(u64, Stream)>,
    furthest: u64,
    restarts: u32,
}

pub struct Streams {
    file: PathBuf,
    codec: Codec,
    /// The length of the tar stream.
    size: u64,
    pool: Arc<Mutex<Pool>>,
    /// The whole stream on disk, once reading has proved to be out of order.
    spool: Mutex<Option<Arc<File>>>,
}

impl Streams {
    pub fn new(file: PathBuf, codec: Codec, size: u64) -> Self {
        Streams { file, codec, size, pool: Arc::default(), spool: Mutex::default() }
    }

    /// The `length` bytes of the tar stream from `offset`.
    pub fn read(&self, offset: u64, length: u64) -> io::Result<Stream> {
        if self.codec == Codec::Plain {
            let mut file = File::open(&self.file)?;
            file.seek(SeekFrom::Start(offset))?;
            return Ok(Box::new(Part { input: Some(file.into()), skip: 0, left: length }));
        }
        if let Some(spool) = self.spooled(false) {
            return Ok(Box::new(Spooled { file: spool, at: offset, left: length }));
        }
        let mut pool = lock(&self.pool);
        let usable = pool.spare.iter().enumerate().filter(|(_, s)| s.0 <= offset);
        let best = usable.max_by_key(|(_, s)| s.0).map(|(i, _)| i);
        let (at, stream) = match best {
            Some(i) => pool.spare.swap_remove(i),
            None => {
                if offset < pool.furthest {
                    pool.restarts += 1;
                }
                if pool.restarts > RESTARTS && self.size <= SPOOL_LIMIT {
                    drop(pool);
                    let spool = self.spooled(true);
                    pool = lock(&self.pool);
                    if let Some(spool) = spool {
                        return Ok(Box::new(Spooled { file: spool, at: offset, left: length }));
                    }
                    // Without room for it, do not try again straight away.
                    pool.restarts = 0;
                }
                (0, decoder(self.codec, File::open(&self.file)?))
            }
        };
        pool.furthest = pool.furthest.max(offset);
        drop(pool);
        let input = Input { stream, at, pool: Some(self.pool.clone()) };
        Ok(Box::new(Part { input: Some(input), skip: offset - at, left: length }))
    }

    /// The stream on disk, unpacking it first if `make`. Readers never wait for
    /// another one that is doing that.
    fn spooled(&self, make: bool) -> Option<Arc<File>> {
        let mut spool = match self.spool.try_lock() {
            Ok(spool) => spool,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        if spool.is_none() && make {
            *spool = self.unpack().ok().map(Arc::new);
        }
        spool.clone()
    }

    fn unpack(&self) -> io::Result<File> {
        let mut file = tempfile::tempfile()?;
        let mut input = decoder(self.codec, File::open(&self.file)?).take(self.size);
        let mut buffer = vec![0; 1 << 16];
        loop {
            match input.read(&mut buffer) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // A damaged archive is kept as far as it goes.
                Ok(0) | Err(_) => return Ok(file),
                Ok(n) => file.write_all(&buffer[..n])?,
            }
        }
    }
}

/// A stream lent out by the pool, or a file of its own.
struct Input {
    stream: Stream,
    at: u64,
    pool: Option<Arc<Mutex<Pool>>>,
}

impl From<File> for Input {
    fn from(file: File) -> Self {
        Input { stream: Box::new(file), at: 0, pool: None }
    }
}

/// Some bytes further on in a stream, which goes back to the pool afterwards.
struct Part {
    /// Gone once it has failed: it is in no state to be used again.
    input: Option<Input>,
    skip: u64,
    left: u64,
}

fn cut_short() -> io::Error {
    io::Error::new(ErrorKind::UnexpectedEof, "the archive ends before this file does")
}

impl Part {
    /// Skip what is still ahead, then read.
    fn take(input: &mut Input, skip: &mut u64, buffer: &mut [u8]) -> io::Result<usize> {
        if *skip > 0 {
            let passed = io::copy(&mut (&mut input.stream).take(*skip), &mut io::sink())?;
            input.at += passed;
            if passed < *skip {
                return Err(cut_short());
            }
            *skip = 0;
        }
        let n = input.stream.read(buffer)?;
        input.at += n as u64;
        if n == 0 { Err(cut_short()) } else { Ok(n) }
    }
}

impl Read for Part {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = buffer.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        if most == 0 {
            return Ok(0);
        }
        let input = self.input.as_mut().ok_or_else(cut_short)?;
        match Self::take(input, &mut self.skip, &mut buffer[..most]) {
            Ok(n) => {
                self.left -= n as u64;
                Ok(n)
            }
            Err(e) => {
                self.input = None;
                Err(e)
            }
        }
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let Some(Input { stream, at, pool: Some(pool) }) = self.input.take() else {
            return;
        };
        let mut pool = lock(&pool);
        pool.spare.push((at, stream));
        if pool.spare.len() > SPARE {
            // The one furthest behind is the cheapest to get back.
            let behind = pool.spare.iter().enumerate().min_by_key(|(_, s)| s.0).map(|(i, _)| i);
            if let Some(i) = behind {
                pool.spare.swap_remove(i);
            }
        }
    }
}

/// Part of the unpacked file, read without moving a position others share.
struct Spooled {
    file: Arc<File>,
    at: u64,
    left: u64,
}

impl Read for Spooled {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = buffer.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        if most == 0 {
            return Ok(0);
        }
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(&*self.file, &mut buffer[..most], self.at)?;
        // It moves the position, which nothing here uses.
        #[cfg(windows)]
        let n =
            std::os::windows::fs::FileExt::seek_read(&*self.file, &mut buffer[..most], self.at)?;
        if n == 0 {
            return Err(cut_short());
        }
        self.at += n as u64;
        self.left -= n as u64;
        Ok(n)
    }
}
