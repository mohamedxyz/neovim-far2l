//! Just enough msgpack-RPC: our requests, nvim's notifications.

use rmpv::Value;
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// No legitimate message comes close; decoding stops here.
const MAX_MESSAGE: u64 = 16 << 20;
const MAX_DEPTH: usize = 64;

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub enum Out {
    Message(Value),
    /// Only the latest of a run of these is sent.
    Resize(u64, u16, u16),
    /// Close nvim's input.
    Close,
}

type Reply = Result<Value, String>;
/// `None` once the connection is gone.
type Pending = Arc<Mutex<Option<HashMap<u64, SyncSender<Reply>>>>>;

pub struct Client {
    tx: Sender<Out>,
    next: AtomicU64,
    pending: Pending,
}

fn request(id: u64, method: &str, params: Vec<Value>) -> Value {
    Value::Array(vec![0.into(), id.into(), method.into(), Value::Array(params)])
}

impl Client {
    pub fn new(writer: impl Write + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || write_loop(writer, rx));
        Client { tx, next: AtomicU64::new(1), pending: Arc::new(Mutex::new(Some(HashMap::new()))) }
    }

    fn id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// Send a request and ignore the reply.
    pub fn send(&self, method: &str, params: Vec<Value>) {
        let id = self.id();
        let _ = self.tx.send(Out::Message(request(id, method, params)));
    }

    pub fn resize(&self, width: u16, height: u16) {
        let id = self.id();
        let _ = self.tx.send(Out::Resize(id, width, height));
    }

    pub fn call(&self, method: &str, params: Vec<Value>, timeout: Duration) -> Reply {
        let id = self.id();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        lock(&self.pending).as_mut().ok_or("connection closed")?.insert(id, reply_tx);
        let _ = self.tx.send(Out::Message(request(id, method, params)));
        let reply = reply_rx.recv_timeout(timeout);
        if let Some(pending) = lock(&self.pending).as_mut() {
            pending.remove(&id);
        }
        reply.map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "timed out".to_owned(),
            mpsc::RecvTimeoutError::Disconnected => "connection closed".to_owned(),
        })?
    }

    /// Close the channel once what is queued has been written.
    #[cfg_attr(unix, allow(dead_code))]
    pub fn close(&mut self) {
        let _ = self.tx.send(Out::Close);
    }

    /// The reading half, to be run on its own thread.
    pub fn reader(&self) -> Reader {
        Reader { tx: self.tx.clone(), pending: self.pending.clone() }
    }
}

fn write_loop(mut writer: impl Write, rx: Receiver<Out>) {
    let mut held = None;
    while let Some(out) = held.take().or_else(|| rx.recv().ok()) {
        let message = match out {
            Out::Close => break,
            Out::Message(m) => m,
            Out::Resize(mut id, mut w, mut h) => {
                for next in rx.try_iter() {
                    match next {
                        Out::Resize(i, nw, nh) => (id, w, h) = (i, nw, nh),
                        other => {
                            held = Some(other);
                            break;
                        }
                    }
                }
                request(id, "nvim_ui_try_resize", vec![w.into(), h.into()])
            }
        };
        let mut bytes = Vec::new();
        if rmpv::encode::write_value(&mut bytes, &message).is_err()
            || writer.write_all(&bytes).and_then(|()| writer.flush()).is_err()
        {
            break;
        }
    }
}

pub struct Reader {
    tx: Sender<Out>,
    pending: Pending,
}

impl Reader {
    /// Read until the stream ends (`Ok`) or turns to garbage (`Err`).
    /// `notify` gets the method and parameters of everything nvim sends.
    pub fn run(
        self,
        input: impl BufRead,
        notify: impl FnMut(&str, &[Value]),
    ) -> Result<(), String> {
        let result = self.decode(input, notify);
        // Wakes anyone waiting in `call`.
        *lock(&self.pending) = None;
        result
    }

    fn decode(
        &self,
        input: impl BufRead,
        mut notify: impl FnMut(&str, &[Value]),
    ) -> Result<(), String> {
        let mut input = input.take(MAX_MESSAGE);
        loop {
            input.set_limit(MAX_MESSAGE);
            match input.fill_buf() {
                Ok([]) => return Ok(()),
                Err(e) if e.kind() != io::ErrorKind::Interrupted => return Ok(()),
                _ => {}
            }
            let message = match rmpv::decode::read_value_with_max_depth(&mut input, MAX_DEPTH) {
                Ok(message) => message,
                // Cut off by the far end dying, not by our limit.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && input.limit() > 0 => {
                    return Ok(());
                }
                Err(e) => return Err(e.to_string()),
            };
            self.dispatch(&message, &mut notify)?;
        }
    }

    fn dispatch(
        &self,
        message: &Value,
        notify: &mut impl FnMut(&str, &[Value]),
    ) -> Result<(), String> {
        let bad = || "unexpected message".to_owned();
        let parts = message.as_array().ok_or_else(bad)?;
        match (parts.first().and_then(Value::as_u64), parts.as_slice()) {
            (Some(0), [_, id, method, params]) => {
                // nvim waits for the answer, which makes this the one way to
                // hear from it reliably while it is exiting.
                if let (Some(method), Some(params)) = (method.as_str(), params.as_array()) {
                    notify(method, params);
                }
                let reply =
                    vec![1.into(), id.clone(), "nfar does not take requests".into(), Value::Nil];
                let _ = self.tx.send(Out::Message(Value::Array(reply)));
            }
            (Some(1), [_, id, error, result]) => {
                let id = id.as_u64().ok_or_else(bad)?;
                let waiting = lock(&self.pending).as_mut().and_then(|p| p.remove(&id));
                if let Some(waiting) = waiting {
                    let reply =
                        if error.is_nil() { Ok(result.clone()) } else { Err(error.to_string()) };
                    let _ = waiting.send(reply);
                }
            }
            (Some(2), [_, method, params]) => {
                notify(method.as_str().ok_or_else(bad)?, params.as_array().ok_or_else(bad)?);
            }
            _ => return Err(bad()),
        }
        Ok(())
    }
}

/// Look up `key` in a msgpack map.
pub fn field<'a>(map: &'a Value, key: &str) -> Option<&'a Value> {
    map.as_map()?.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> Result<(), String> {
        Client::new(io::sink()).reader().run(bytes, |_, _| {})
    }

    #[test]
    fn malformed_input_is_an_error_not_a_panic() {
        assert!(read(b"").is_ok());
        assert!(read(&[0x93, 0x02]).is_ok(), "truncated is just the end");
        assert!(read(b"hello").is_err());
        assert!(read(&[0x91; 100_000]).is_err(), "too deep");
        assert!(read(&[0x92, 0x07, 0xc0]).is_err());
        let mut huge = vec![0xdd, 0xff, 0xff, 0xff, 0xff];
        huge.resize(MAX_MESSAGE as usize + 10, 0xc0);
        assert!(read(&huge).is_err(), "too long");
    }
}
