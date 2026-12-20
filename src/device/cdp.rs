//! A small client for the DevTools protocol that Chrome, Edge and other Chromium browsers speak: JSON messages over a
//! WebSocket to this computer itself.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub struct Cdp {
    out: Mutex<TcpStream>,
    inbox: Mutex<Inbox>,
    bell: Condvar,
}

#[derive(Default)]
struct Inbox {
    next: u64,
    /// Calls that are waited for, and their answers.
    calls: HashMap<u64, Option<Value>>,
    closed: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What an event is: the session it is from ("" for the browser itself), its name and its parameters.
pub type OnEvent = Box<dyn FnMut(&Arc<Cdp>, &str, &str, &Value) + Send>;

impl Cdp {
    /// Connect to the browser's DevTools at `port`. Events go to `on_event`, on a thread of their own: it may
    /// [`Cdp::send`], but not wait for an answer.
    pub fn connect(port: u16, path: &str, mut on_event: OnEvent) -> Result<Arc<Cdp>> {
        let mut s = TcpStream::connect(("127.0.0.1", port)).context("connecting to the browser")?;
        s.set_nodelay(true)?;
        s.set_read_timeout(Some(Duration::from_secs(10)))?;
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: Z3JhcGhlbmUtd2ViLXRlc3Q=\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )?;
        let mut r = BufReader::with_capacity(1 << 16, s.try_clone()?);
        let mut head = vec![];
        while !head.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            r.read_exact(&mut b).context("the browser did not answer")?;
            head.push(b[0]);
        }
        let status = String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_string();
        if !status.contains(" 101") {
            bail!("the browser refused the connection: {status}");
        }
        s.set_read_timeout(None)?;
        let me = Arc::new(Cdp { out: Mutex::new(s), inbox: Default::default(), bell: Condvar::new() });
        // (Weak: the connection ends with its last user, not with this thread.)
        let weak = Arc::downgrade(&me);
        std::thread::spawn(move || {
            while let Ok(text) = read_message(&mut r, &weak) {
                let Some(me) = weak.upgrade() else { return };
                let Ok(v) = serde_json::from_slice::<Value>(&text) else { continue };
                if let Some(id) = v["id"].as_u64() {
                    if let Some(slot) = lock(&me.inbox).calls.get_mut(&id) {
                        *slot = Some(v);
                    }
                } else if let Some(method) = v["method"].as_str() {
                    on_event(&me, v["sessionId"].as_str().unwrap_or(""), method, &v["params"]);
                }
                me.bell.notify_all();
            }
            if let Some(me) = weak.upgrade() {
                lock(&me.inbox).closed = true;
                me.bell.notify_all();
            }
        });
        Ok(me)
    }

    fn post(&self, session: &str, method: &str, params: Value, wait: bool) -> Result<u64> {
        let id = {
            let mut i = lock(&self.inbox);
            if i.closed {
                bail!("the browser has closed");
            }
            i.next += 1;
            let id = i.next;
            if wait {
                i.calls.insert(id, None);
            }
            id
        };
        let mut m = json!({"id": id, "method": method, "params": params});
        if !session.is_empty() {
            m["sessionId"] = json!(session);
        }
        write_message(&mut *lock(&self.out), 1, m.to_string().as_bytes()).context("the browser has closed")?;
        Ok(id)
    }

    /// Ask for something without waiting for the answer.
    pub fn send(&self, session: &str, method: &str, params: Value) {
        let _ = self.post(session, method, params, false);
    }

    /// Call a method and wait for its result.
    pub fn call(&self, session: &str, method: &str, params: Value, wait: Duration) -> Result<Value> {
        Ok(self.call_unless(session, method, params, wait, &|| false)?.unwrap_or_default())
    }

    /// The same, but `None` as soon as `stop` says that there will be no answer for now (a dialog blocks the page).
    pub fn call_unless(
        &self,
        session: &str,
        method: &str,
        params: Value,
        wait: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<Value>> {
        let id = self.post(session, method, params, true)?;
        let until = Instant::now() + wait;
        loop {
            // (Before the lock: `stop` takes one of its own, which the reading thread holds while it answers.)
            let stopped = stop();
            let mut i = lock(&self.inbox);
            if let Some(Some(v)) = i.calls.get(&id) {
                let v = v.clone();
                i.calls.remove(&id);
                if let Some(e) = v["error"]["message"].as_str() {
                    bail!("{method}: {e}");
                }
                return Ok(Some(v["result"].clone()));
            }
            if stopped {
                i.calls.remove(&id);
                return Ok(None);
            }
            if i.closed {
                bail!("the browser has closed");
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                i.calls.remove(&id);
                bail!("{method}: no answer from the page within {} s", wait.as_secs());
            }
            drop(self.bell.wait_timeout(i, left.min(Duration::from_millis(50))));
        }
    }

    pub fn closed(&self) -> bool {
        lock(&self.inbox).closed
    }
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let _ = lock(&self.out).shutdown(std::net::Shutdown::Both);
    }
}

/// One whole text message; pings are answered on the way.
fn read_message<R: Read>(r: &mut R, me: &std::sync::Weak<Cdp>) -> io::Result<Vec<u8>> {
    let mut whole = vec![];
    loop {
        let (last, kind, mut data) = read_frame(r)?;
        match kind {
            8 => return Err(io::ErrorKind::UnexpectedEof.into()),
            9 => {
                if let Some(me) = me.upgrade() {
                    write_message(&mut *lock(&me.out), 10, &data)?;
                }
            }
            10 => {}
            _ => {
                whole.append(&mut data);
                if last {
                    return Ok(whole);
                }
            }
        }
    }
}

/// (Is it the message's last frame, its kind, its data.)
fn read_frame<R: Read>(r: &mut R) -> io::Result<(bool, u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    r.read_exact(&mut h)?;
    let len = match h[1] & 127 {
        126 => {
            let mut b = [0; 2];
            r.read_exact(&mut b)?;
            u64::from(u16::from_be_bytes(b))
        }
        127 => {
            let mut b = [0; 8];
            r.read_exact(&mut b)?;
            u64::from_be_bytes(b)
        }
        n => u64::from(n),
    };
    let mut data = vec![];
    if r.take(len).read_to_end(&mut data)? as u64 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok((h[0] & 128 != 0, h[0] & 15, data))
}

fn write_message<W: Write>(w: &mut W, kind: u8, data: &[u8]) -> io::Result<()> {
    let mut f = Vec::with_capacity(data.len() + 14);
    f.push(128 | kind);
    match data.len() {
        n if n < 126 => f.push(128 | n as u8),
        n if n < 65536 => {
            f.push(128 | 126);
            f.extend((n as u16).to_be_bytes());
        }
        n => {
            f.push(128 | 127);
            f.extend((n as u64).to_be_bytes());
        }
    }
    // (What a client sends has to be masked. Between two programs on one computer, zeros do.)
    f.extend([0; 4]);
    f.extend(data);
    w.write_all(&f)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_of_every_size() {
        for n in [0, 5, 125, 126, 65535, 65536, 200_000] {
            let data: Vec<u8> = (0..n).map(|i| b'a' + (i % 26) as u8).collect();
            let mut wire = vec![];
            write_message(&mut wire, 1, &data).unwrap();
            // What a browser sends back is not masked.
            let at = wire.len() - n - 4;
            wire.drain(at..at + 4);
            wire[1] &= 127;
            let (last, kind, got) = read_frame(&mut wire.as_slice()).unwrap();
            assert_eq!((last, kind, got == data), (true, 1, true), "{n} bytes");
        }
        assert!(read_frame(&mut [0x81, 5, b'a'].as_slice()).is_err(), "cut off");
    }

    #[test]
    fn a_message_in_parts_with_a_ping_between() {
        let wire = [&[0x01, 2, b'a', b'b'][..], &[0x89, 0], &[0x80, 1, b'c']].concat();
        assert_eq!(read_message(&mut wire.as_slice(), &std::sync::Weak::new()).unwrap(), b"abc");
    }
}
