//! Send posted G-code straight to rcnc, the CNC controller (github.com/JonasMerrell/rcnc), when it runs on
//! this computer: it listens on 127.0.0.1 and loads the program, its tools and its setup sheet, so there is no file
//! to save and open.

use std::time::Duration;

use serde_json::{Value, json};

use crate::cam::Cam;
use crate::cam_paths::Toolpath;

/// rcnc's local port (rcnc `crates/app/src/link.rs`).
pub const PORT: u16 = 7350;

/// The tools a program uses, as rcnc's `POST /program` takes them.
pub fn tools(cam: &Cam, paths: &[Toolpath]) -> Value {
    let mut tools: Vec<Value> = vec![];
    let mut seen: Vec<u64> = vec![];
    for p in paths.iter().filter(|p| !p.moves.is_empty()) {
        if seen.contains(&p.tool) {
            continue;
        }
        seen.push(p.tool);
        if let Some(t) = cam.tool(p.tool) {
            let d = t.describe();
            let description = if t.name.is_empty() || t.name == d { d } else { format!("{} - {d}", t.name) };
            tools.push(json!({"number": t.number, "diameter": t.diameter, "description": description}));
        }
    }
    tools.into()
}

/// Send the program; Ok carries rcnc's message.
pub fn send(body: &Value) -> Result<String, String> {
    send_to(PORT, body)
}

/// Send to a port of this computer (the tests' stand-in for rcnc listens on its own).
pub(crate) fn send_to(port: u16, body: &Value) -> Result<String, String> {
    let url = format!("http://127.0.0.1:{port}/program");
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(2)).timeout(Duration::from_secs(20)).build();
    let message = |r: ureq::Response| r.into_string().ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["message"].as_str().map(String::from));
    match agent.post(&url).set("Content-Type", "application/json").send_string(&body.to_string()) {
        Ok(r) => Ok(message(r).unwrap_or_else(|| "Sent to rcnc".into())),
        Err(ureq::Error::Status(_, r)) => Err(message(r).unwrap_or_else(|| "rcnc refused the program".into())),
        Err(ureq::Error::Transport(t)) if matches!(t.kind(), ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns) => {
            Err("rcnc isn't running on this computer: start it, then send again".into())
        }
        // connected, but no answer in time (or the connection broke): it may well have the program already
        Err(ureq::Error::Transport(t)) => Err(format!("rcnc didn't answer ({t}): check whether it loaded the program before sending it again")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A one-shot stand-in for rcnc on a free port of its own (never rcnc's): the port, and the request it gets.
    pub(crate) fn stand_in(reply: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, PORT);
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            // Headers and body can arrive separately: read until the whole body is in.
            let mut req = vec![];
            let mut buf = [0; 65536];
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let Some(head) = req.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                let headers = String::from_utf8_lossy(&req[..head]).to_ascii_lowercase();
                let len = headers.lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                if n == 0 || req.len() >= head + 4 + len {
                    break;
                }
            }
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}", reply.len()).unwrap();
            String::from_utf8(req).unwrap()
        });
        (port, server)
    }

    #[test]
    fn sends_program_json() {
        let (port, server) = stand_in(r#"{"ok":true,"message":"Loaded part.nc in rcnc"}"#);
        let body = json!({"name": "part.nc", "gcode": "G0 X1\nM30", "tools": [{"number": 1, "diameter": 6.0, "description": "6 mm flat"}]});
        assert_eq!(send_to(port, &body).unwrap(), "Loaded part.nc in rcnc");
        let req = server.join().unwrap();
        assert!(req.starts_with("POST /program HTTP/1.1"), "{req}");
        assert!(req.contains("\"diameter\":6.0"), "{req}");
    }
}
