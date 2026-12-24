//! The HTTP/1.1 server under `rcad serve`: small, and careful with clients that aren't. Every read
//! and write has a time limit, a request's head has a size limit, nothing is read of a body until
//! the route asks for it (so a client without the token can't make the server wait for one or make
//! room for one), and each connection has a thread of its own, so a slow one holds up no other.

use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How long a kept connection may wait for its next request.
const IDLE: Duration = Duration::from_secs(120);
/// How long the request line and headers may take to come once they began.
const HEAD_TIME: Duration = Duration::from_secs(15);
/// How long a body or an answer may stand still.
const STALL: Duration = Duration::from_secs(60);
/// Biggest request line and headers together.
const MAX_HEAD: usize = 32 << 10;
/// Connections served at once.
const MAX_CONNECTIONS: usize = 256;

pub struct Http {
    listener: TcpListener,
    stop: AtomicBool,
    open: AtomicUsize,
}

pub struct Request {
    pub method: String,
    pub url: String,
    headers: Vec<(String, String)>,
    /// Content-Length, None when there was none.
    length: Option<u64>,
    /// How much of the body hasn't been read.
    left: u64,
    /// The client waits for "100 Continue" before it sends the body.
    expects: bool,
    stream: BufReader<TcpStream>,
}

pub enum Payload {
    Bytes(Vec<u8>),
    File(std::fs::File),
    /// No body at all (304).
    None,
}

pub struct Response {
    pub code: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Payload,
}

impl Http {
    pub fn bind(addr: &str) -> std::io::Result<Http> {
        Ok(Http { listener: TcpListener::bind(addr)?, stop: AtomicBool::new(false), open: AtomicUsize::new(0) })
    }

    pub fn addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Stop taking connections.
    #[cfg(test)]
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // wakes the accept
        let _ = self.addr().and_then(TcpStream::connect);
    }

    /// Answer requests with `handle` until stopped. `trusted` says whether a request may make the
    /// server wait for the rest of a body no route wanted.
    pub fn run(self: &Arc<Self>, handle: Arc<dyn Fn(&mut Request) -> Response + Send + Sync>, trusted: Arc<dyn Fn(&Request) -> bool + Send + Sync>) {
        loop {
            let stream = self.listener.accept();
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            let stream = match stream {
                Ok((s, _)) => s,
                Err(e) => {
                    // a client gone already, or no file handles left for now: the next may do
                    log::warn!("can't take a connection: {e}");
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
            };
            if self.open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                self.open.fetch_sub(1, Ordering::SeqCst);
                continue; // closed
            }
            let (me, h, t) = (self.clone(), handle.clone(), trusted.clone());
            let spawned = std::thread::Builder::new().spawn(move || {
                let _open = Open(&me.open);
                if let Err(e) = connection(stream, &*h, &*t) {
                    log::debug!("connection ended: {e}");
                }
            });
            if spawned.is_err() {
                self.open.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }
}

/// Counts a connection as closed when its thread ends, however it does.
struct Open<'a>(&'a AtomicUsize);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn bad(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what)
}

fn connection(stream: TcpStream, handle: &(dyn Fn(&mut Request) -> Response + Send + Sync), trusted: &(dyn Fn(&Request) -> bool + Send + Sync)) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(STALL))?;
    let mut reader = BufReader::with_capacity(16 << 10, stream);
    loop {
        let Some(head) = read_head(&mut reader)? else { return Ok(()) };
        let (mut rq, mut keep) = match parse(&head, reader) {
            Ok(r) => r,
            Err((mut reader, code, why)) => {
                let body = Payload::Bytes(serde_json::json!({"error": why}).to_string().into_bytes());
                write_response(reader.get_mut(), Response { code, headers: vec![("Content-Type", "application/json".into())], body }, false, false)?;
                return Ok(());
            }
        };
        rq.stream.get_ref().set_read_timeout(Some(STALL))?;
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(&mut rq)))
            .unwrap_or_else(|_| Response { code: 500, headers: vec![("Content-Type", "application/json".into())], body: Payload::Bytes(b"{\"error\": \"the server failed on that request\"}".to_vec()) });
        // a body nobody read is still on its way: the connection ends with this answer
        keep &= rq.left == 0;
        write_response(rq.stream.get_mut(), res, keep, rq.method == "HEAD")?;
        if !keep {
            // closing with input unread resets the connection, and the client may never see the
            // answer: take in the rest first, more of it from a client with the token
            rq.stream.get_ref().shutdown(Shutdown::Write)?;
            let (most, time) = if trusted(&rq) { (rq.left, Duration::from_secs(600)) } else { (rq.left.min(1 << 20), Duration::from_secs(5)) };
            if !rq.expects {
                drain(&mut rq.stream, most, time);
            }
            return Ok(());
        }
        reader = rq.stream;
    }
}

fn drain(r: &mut BufReader<TcpStream>, most: u64, time: Duration) {
    let end = Instant::now() + time;
    let mut left = most;
    let mut buf = [0u8; 16 << 10];
    let _ = r.get_ref().set_read_timeout(Some(time.min(STALL)));
    while left > 0 && Instant::now() < end {
        let n = (buf.len() as u64).min(left) as usize;
        match r.read(&mut buf[..n]) {
            Ok(n) if n > 0 => left -= n as u64,
            _ => return,
        }
    }
}

/// The request line and headers, up to the blank line; None when the client closed or went idle.
fn read_head(r: &mut BufReader<TcpStream>) -> std::io::Result<Option<String>> {
    r.get_ref().set_read_timeout(Some(IDLE))?;
    match r.fill_buf() {
        Ok([]) | Err(_) => return Ok(None),
        Ok(_) => {}
    }
    let end = Instant::now() + HEAD_TIME;
    let mut head: Vec<u8> = vec![];
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(bad("the request took too long"));
        }
        r.get_ref().set_read_timeout(Some(left))?;
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return Err(bad("the request ended half way"));
        }
        // up to and with the end of this line
        let n = buf.iter().position(|b| *b == b'\n').map_or(buf.len(), |i| i + 1);
        head.extend_from_slice(&buf[..n]);
        r.consume(n);
        if head.len() > MAX_HEAD {
            return Err(bad("the request's head is too big"));
        }
        if head == b"\r\n" || head == b"\n" {
            head.clear(); // blank lines before a request are allowed
        } else if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            return String::from_utf8(head).map(Some).map_err(|_| bad("the request isn't text"));
        }
    }
}

/// The request, and whether its connection stays open; else the reader back, a status and why.
#[allow(clippy::type_complexity)]
fn parse(head: &str, reader: BufReader<TcpStream>) -> Result<(Request, bool), (BufReader<TcpStream>, u16, &'static str)> {
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(url), Some(version), None) = (first.next(), first.next(), first.next(), first.next()) else { return Err((reader, 400, "bad request line")) };
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Err((reader, 505, "only HTTP/1.1 here"));
    }
    let mut headers = vec![];
    for l in lines.filter(|l| !l.is_empty()) {
        match l.split_once(':') {
            Some((k, v)) if !k.is_empty() && !k.contains(char::is_whitespace) => headers.push((k.to_string(), v.trim().to_string())),
            _ => return Err((reader, 400, "bad header")),
        }
    }
    let get = |name: &str| headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
    if !get("Transfer-Encoding").is_empty() {
        return Err((reader, 411, "say how long the body is (Content-Length)"));
    }
    let length = match get("Content-Length")[..] {
        [] => None,
        [n] if n.bytes().all(|b| b.is_ascii_digit()) => match n.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return Err((reader, 400, "bad Content-Length")),
        },
        _ => return Err((reader, 400, "bad Content-Length")),
    };
    let connection = get("Connection").join(",").to_ascii_lowercase();
    let keep = if version == "HTTP/1.0" { connection.contains("keep-alive") } else { !connection.contains("close") };
    let expects = get("Expect").iter().any(|v| v.eq_ignore_ascii_case("100-continue"));
    Ok((Request { method: method.into(), url: url.into(), headers, length, left: length.unwrap_or(0), expects, stream: reader }, keep))
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn body_length(&self) -> Option<usize> {
        self.length.map(|n| usize::try_from(n).unwrap_or(usize::MAX))
    }

    /// The whole body, unless it is over `max` bytes or stops coming.
    pub fn body(&mut self, max: usize) -> Result<Vec<u8>, String> {
        if self.left > max as u64 {
            return Err("too big".into());
        }
        if std::mem::take(&mut self.expects) {
            self.stream.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n").map_err(|e| e.to_string())?;
        }
        // (room is made as it comes, not for what the client says will)
        let mut out = vec![];
        let mut buf = vec![0u8; 64 << 10];
        while self.left > 0 {
            let n = (buf.len() as u64).min(self.left) as usize;
            match self.stream.read(&mut buf[..n]) {
                Ok(0) => return Err(format!("short body {}/{}", out.len(), self.length.unwrap_or(0))),
                Ok(n) => {
                    out.extend_from_slice(&buf[..n]);
                    self.left -= n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("the body stopped coming: {e}")),
            }
        }
        Ok(out)
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        422 => "Unprocessable Content",
        428 => "Precondition Required",
        500 => "Internal Server Error",
        505 => "HTTP Version Not Supported",
        507 => "Insufficient Storage",
        _ => "Status",
    }
}

fn write_response(s: &mut TcpStream, r: Response, keep: bool, head_only: bool) -> std::io::Result<()> {
    let mut w = BufWriter::with_capacity(64 << 10, s);
    write!(w, "HTTP/1.1 {} {}\r\n", r.code, reason(r.code))?;
    for (k, v) in &r.headers {
        write!(w, "{k}: {v}\r\n")?;
    }
    let len = match &r.body {
        Payload::Bytes(b) => Some(b.len() as u64),
        Payload::File(f) => Some(f.metadata()?.len()),
        Payload::None => None,
    };
    if let Some(n) = len {
        write!(w, "Content-Length: {n}\r\n")?;
    }
    write!(w, "Connection: {}\r\n\r\n", if keep { "keep-alive" } else { "close" })?;
    match r.body {
        _ if head_only => {}
        Payload::Bytes(b) => w.write_all(&b)?,
        Payload::File(f) => {
            let n = len.unwrap_or(0);
            if std::io::copy(&mut f.take(n), &mut w)? != n {
                return Err(bad("the file got shorter while it was sent"));
            }
        }
        Payload::None => {}
    }
    w.flush()
}
