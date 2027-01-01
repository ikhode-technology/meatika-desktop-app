// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! MCP over HTTP, for an AI that is given an address rather than a program
//! to start: Claude on the web, which reaches it through a tunnel, and apps
//! on this computer that take a URL.
//!
//! The Streamable HTTP transport without its optional parts. Each POST
//! carries one message and is answered with JSON, never a stream; there is
//! no session to keep, so a client that lost its place simply asks again.
//! It listens on loopback alone. What lets a caller in is the address
//! itself: its last part is a secret, and anything asked anywhere else is
//! told there is nothing there.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use meatika_api::{ApiError, Request};
use serde_json::{Value, json};

use crate::backend::{Backend, Window};
use crate::protocol::Answerer;

/// The most one request may hold: its first lines, and its message.
const MAX_HEAD: u64 = 32 * 1024;
const MAX_BODY: usize = 8 * 1024 * 1024;
/// How long a caller may take over sending its request.
const PATIENCE: Duration = Duration::from_secs(30);
/// Requests under way at once; past them a caller is told to come back.
const MOST: usize = 32;
/// The longest one tool waits, in seconds: what carries the request over
/// the internet gives up on an answer a little after a minute and a half.
const LONGEST_WAIT: f64 = 50.0;

/// Who asked last, for the window to show that the link is in use.
#[derive(Clone, Debug)]
pub struct Seen {
    /// What the AI calls itself, or empty before it said.
    pub client: String,
    /// When it last asked for anything.
    pub at: Instant,
}

/// MCP served over HTTP until this is dropped.
pub struct Http {
    address: SocketAddr,
    path: String,
    seen: Arc<Mutex<Option<Seen>>>,
    stop: Arc<AtomicBool>,
}

/// The window's own server, found when the first tool is used and again
/// whenever it was lost.
#[derive(Default)]
struct Found(Option<Window>);

impl Backend for Found {
    fn call(&mut self, request: Request) -> Result<Value, ApiError> {
        if self.0.is_none() {
            self.0 = Some(Window::find().map_err(ApiError::failed)?);
        }
        match &mut self.0 {
            Some(window) => window.call(request),
            None => Err(ApiError::failed("the Meatika window could not be reached")),
        }
    }

    fn describe(&self) -> Value {
        json!({ "mode": "window" })
    }
}

impl Http {
    /// Serves the window's tools on a free port of this computer, to
    /// whoever knows `secret`.
    pub fn start(secret: &str) -> Result<Http, String> {
        Http::serve(secret, Box::new(Found::default()))
    }

    /// As [`Http::start`], with what the tools reach given.
    pub fn serve(secret: &str, backend: Box<dyn Backend>) -> Result<Http, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|error| format!("could not open a port on this computer: {error}"))?;
        let address = listener
            .local_addr()
            .map_err(|error| format!("could not read the port opened: {error}"))?;
        let path = format!("/mcp/{secret}");
        let seen: Arc<Mutex<Option<Seen>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let desk = Arc::new(Desk {
            path: path.clone(),
            seen: Arc::clone(&seen),
            work: Mutex::new((Answerer::new(), backend)),
            under_way: AtomicUsize::new(0),
        });
        let stopping = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("meatika mcp http".to_owned())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(stream) = stream else {
                        // A burst that ran the process out of handles, say:
                        // not a reason to spin.
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    };
                    let desk = Arc::clone(&desk);
                    let _ = std::thread::Builder::new()
                        .name("meatika mcp call".to_owned())
                        .spawn(move || desk.meet(stream));
                }
            })
            .map_err(|error| format!("could not start the server: {error}"))?;
        Ok(Http {
            address,
            path,
            seen,
            stop,
        })
    }

    /// The port it listens on.
    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// The secret part of its address, from the slash.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Who asked last, if anyone has.
    pub fn seen(&self) -> Option<Seen> {
        self.seen.lock().ok()?.clone()
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The listener is waiting for a caller: be one.
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_millis(200));
    }
}

/// What every caller's thread shares.
struct Desk {
    path: String,
    seen: Arc<Mutex<Option<Seen>>>,
    /// One message is worked on at a time, as over standard input.
    work: Mutex<(Answerer, Box<dyn Backend>)>,
    under_way: AtomicUsize,
}

/// A request as read off the wire.
struct Asked {
    method: String,
    path: String,
    body: Vec<u8>,
}

impl Desk {
    fn meet(&self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(PATIENCE));
        let _ = stream.set_write_timeout(Some(PATIENCE));
        let _ = stream.set_nodelay(true);
        let busy = self.under_way.fetch_add(1, Ordering::Relaxed) >= MOST;
        let (status, body) = if busy {
            (503, None)
        } else {
            match read(&stream) {
                Ok(asked) => self.answer(&asked),
                Err(status) => (status, None),
            }
        };
        self.under_way.fetch_sub(1, Ordering::Relaxed);
        let _ = write(&mut stream, status, body.as_ref());
    }

    fn answer(&self, asked: &Asked) -> (u16, Option<Value>) {
        if !same(asked.path.as_bytes(), self.path.as_bytes()) {
            return (404, None);
        }
        match asked.method.as_str() {
            "POST" => {}
            // No session to end, and no stream to open.
            "DELETE" => return (200, None),
            _ => return (405, None),
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(&asked.body) else {
            return (400, None);
        };
        self.note(&message);
        shorten_wait(&mut message);
        let Ok(mut work) = self.work.lock() else {
            return (500, None);
        };
        let (answerer, backend) = &mut *work;
        match answerer.answer(message, backend.as_mut()) {
            Some(reply) => (200, Some(reply)),
            None => (202, None),
        }
    }

    fn note(&self, message: &Value) {
        let Ok(mut seen) = self.seen.lock() else {
            return;
        };
        let client = message
            .pointer("/params/clientInfo/name")
            .and_then(Value::as_str)
            .map(|name| name.chars().filter(|c| !c.is_control()).take(40).collect())
            .or_else(|| seen.as_ref().map(|seen| seen.client.clone()))
            .unwrap_or_default();
        *seen = Some(Seen {
            client,
            at: Instant::now(),
        });
    }
}

/// An export is waited for a little at a time: the tool says to call again.
fn shorten_wait(message: &mut Value) {
    if message.pointer("/params/name").and_then(Value::as_str) != Some("export_wait") {
        return;
    }
    if let Some(arguments) = message
        .pointer_mut("/params/arguments")
        .and_then(Value::as_object_mut)
    {
        let asked = arguments
            .get("timeoutSeconds")
            .and_then(Value::as_f64)
            .unwrap_or(LONGEST_WAIT);
        arguments.insert("timeoutSeconds".to_owned(), json!(asked.min(LONGEST_WAIT)));
    }
}

/// Whether two addresses are one, in a time that says nothing of where they
/// part.
fn same(asked: &[u8], path: &[u8]) -> bool {
    asked.len() == path.len()
        && asked.iter().zip(path).fold(0, |apart, (a, b)| apart | (a ^ b)) == 0
}

/// Reads one request, or the status that turns it away.
fn read(stream: &TcpStream) -> Result<Asked, u16> {
    let mut input = BufReader::new(stream);
    let mut head = (&mut input).take(MAX_HEAD);
    let mut line = String::new();
    head.read_line(&mut line).map_err(|_| 400_u16)?;
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err(400);
    };
    let method = method.to_owned();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    let (mut length, mut chunked, mut waits) = (0_usize, false, false);
    loop {
        let mut line = String::new();
        if head.read_line(&mut line).map_err(|_| 400_u16)? == 0 {
            return Err(431);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(400);
        };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().map_err(|_| 400_u16)?,
            "transfer-encoding" => chunked = value.eq_ignore_ascii_case("chunked"),
            "expect" => waits = value.eq_ignore_ascii_case("100-continue"),
            _ => {}
        }
    }
    if length > MAX_BODY {
        return Err(413);
    }
    if waits {
        let mut out = stream;
        let _ = out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    let body = if chunked {
        read_chunks(&mut input)?
    } else {
        let mut body = vec![0; length];
        input.read_exact(&mut body).map_err(|_| 400_u16)?;
        body
    };
    Ok(Asked { method, path, body })
}

/// A body sent in pieces, each with its length before it.
fn read_chunks(input: &mut impl BufRead) -> Result<Vec<u8>, u16> {
    let mut body = Vec::new();
    loop {
        let mut line = String::new();
        input
            .by_ref()
            .take(1024)
            .read_line(&mut line)
            .map_err(|_| 400_u16)?;
        let size = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| 400_u16)?;
        if size == 0 {
            return Ok(body);
        }
        if size > MAX_BODY || body.len() + size > MAX_BODY {
            return Err(413);
        }
        let from = body.len();
        body.resize(from + size, 0);
        input.read_exact(&mut body[from..]).map_err(|_| 400_u16)?;
        let mut end = [0; 2];
        input.read_exact(&mut end).map_err(|_| 400_u16)?;
    }
}

fn write(stream: &mut TcpStream, status: u16, body: Option<&Value>) -> std::io::Result<()> {
    let said = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let text = body.map(Value::to_string).unwrap_or_default();
    let kind = if body.is_some() {
        "Content-Type: application/json\r\n"
    } else {
        ""
    };
    let allow = if status == 405 { "Allow: POST, DELETE\r\n" } else { "" };
    write!(
        stream,
        "HTTP/1.1 {status} {said}\r\n{kind}{allow}Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backend that answers every request with an empty object.
    struct Idle;

    impl Backend for Idle {
        fn call(&mut self, _request: Request) -> Result<Value, ApiError> {
            Ok(json!({}))
        }

        fn describe(&self) -> Value {
            json!({ "mode": "test" })
        }
    }

    fn ask(http: &Http, request: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(http.address).expect("it listens");
        stream.write_all(request.as_bytes()).expect("sent");
        let mut text = String::new();
        stream.read_to_string(&mut text).expect("answered");
        let status = text[9..12].parse().expect("a status");
        let body = text.split_once("\r\n\r\n").map_or("", |(_, body)| body);
        (status, body.to_owned())
    }

    fn post(http: &Http, path: &str, body: &str) -> (u16, String) {
        let length = body.len();
        ask(
            http,
            &format!("POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {length}\r\n\r\n{body}"),
        )
    }

    #[test]
    fn a_client_connects_lists_the_tools_and_is_remembered() {
        let http = Http::serve("s3cret", Box::new(Idle)).expect("starts");
        assert!(http.seen().is_none());
        let (status, body) = post(
            &http,
            "/mcp/s3cret",
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"Claude"}}}"#,
        );
        assert_eq!(status, 200);
        let reply: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(http.seen().expect("seen").client, "Claude");

        let (status, body) = post(
            &http,
            "/mcp/s3cret",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        );
        assert_eq!((status, body.as_str()), (202, ""));

        let (status, body) = post(
            &http,
            "/mcp/s3cret",
            r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#,
        );
        assert_eq!(status, 200);
        let reply: Value = serde_json::from_str(&body).expect("json");
        assert!(reply["result"]["tools"].as_array().is_some_and(|tools| tools.len() > 20));
        assert_eq!(http.seen().expect("seen").client, "Claude");
    }

    #[test]
    fn without_the_secret_there_is_nothing_there() {
        let http = Http::serve("s3cret", Box::new(Idle)).expect("starts");
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        for path in ["/", "/mcp", "/mcp/", "/mcp/s3creT", "/mcp/s3cret/x", "/.well-known/oauth-protected-resource"] {
            assert_eq!(post(&http, path, ping).0, 404, "{path}");
        }
        assert!(http.seen().is_none());
        assert_eq!(ask(&http, "GET /mcp/s3cret HTTP/1.1\r\n\r\n").0, 405);
    }

    #[test]
    fn a_body_in_chunks_is_read_whole_and_a_bad_one_refused() {
        let http = Http::serve("s", Box::new(Idle)).expect("starts");
        let (status, body) = ask(
            &http,
            "POST /mcp/s HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n\
             10\r\n{\"jsonrpc\":\"2.0\"\r\n18\r\n,\"id\":1,\"method\":\"ping\"}\r\n0\r\n\r\n",
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(post(&http, "/mcp/s", "{ not json").0, 400);
        assert_eq!(
            ask(&http, "POST /mcp/s HTTP/1.1\r\nContent-Length: 99999999999\r\n\r\n").0,
            413
        );
    }

    #[test]
    fn an_export_is_not_waited_for_past_what_the_way_there_allows() {
        let mut long = json!({ "params": { "name": "export_wait", "arguments": { "job": "j", "timeoutSeconds": 600 } } });
        shorten_wait(&mut long);
        assert_eq!(long["params"]["arguments"]["timeoutSeconds"], 50.0);
        let mut short = json!({ "params": { "name": "export_wait", "arguments": { "timeoutSeconds": 5 } } });
        shorten_wait(&mut short);
        assert_eq!(short["params"]["arguments"]["timeoutSeconds"], 5.0);
    }
}
