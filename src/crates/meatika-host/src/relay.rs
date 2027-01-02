// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The way from an AI on the web to this computer, through meatika.dev.
//!
//! Claude on the web is given the website's address and signs in there to
//! the person's own account. What it asks of the editor waits on the website
//! for the Meatika signed in to that same account, which comes for it: this
//! computer only ever calls out, so there is no port to open and nothing
//! here anyone could find. Turned off, or with Meatika closed, nobody comes,
//! and the website tells the AI so.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::account::Hub;
use crate::net::Trust;

const CONNECT: Duration = Duration::from_secs(15);
/// The website answers a wait within 25 seconds, with work or without.
const WAIT: Duration = Duration::from_secs(45);
/// An answer may carry a picture.
const SEND: Duration = Duration::from_secs(60);
/// How long between tries while the website can't be reached, at most.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// How often a pause looks whether it is over.
const TICK: Duration = Duration::from_millis(200);
/// How long closing waits to say so.
const GOODBYE: Duration = Duration::from_millis(800);

/// How the way stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Standing {
    /// Not heard from the website yet.
    #[default]
    Connecting,
    /// It hands over what is asked.
    On,
    /// It can't be reached; tried again by itself.
    Lost,
    /// It does not take the sign-in any more. Over until a new one.
    SignedOut,
}

/// Who asked last, for the window to show that it is in use.
#[derive(Clone, Debug)]
pub struct Seen {
    /// What the AI calls itself.
    pub client: String,
    /// When it last asked for anything.
    pub at: Instant,
}

#[derive(Default)]
struct State {
    standing: Standing,
    seen: Option<Seen>,
}

/// Something asked of this computer.
#[derive(Deserialize)]
struct Work {
    id: String,
    #[serde(default)]
    client: String,
    message: Value,
}

/// The way, open until this is dropped.
pub struct Relay {
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
    line: Arc<Line>,
}

/// The website's address, and who this is there.
struct Line {
    poll: String,
    answer: String,
    token: String,
    device: String,
}

/// What became of a call.
enum Call {
    /// The website's answer, empty where it had nothing to say.
    Heard(String),
    /// It does not know the sign-in.
    Unknown,
    /// It could not be reached, or is not well; why, for the log.
    Failed(String),
}

impl Line {
    fn call(&self, url: &str, read: Duration, body: &Value) -> Call {
        let bearer = format!("Bearer {}", self.token);
        let agent = format!("Meatika/{}", env!("CARGO_PKG_VERSION"));
        let prepare = |request: ureq::Request| {
            request
                .set("User-Agent", &agent)
                .set("Accept", "application/json")
                .set("Authorization", &bearer)
        };
        match crate::net::post_json(url, CONNECT, read, Trust::System, &prepare, &body.to_string()) {
            Ok(response) => match response.into_string() {
                Ok(text) => Call::Heard(text),
                Err(error) => Call::Failed(error.to_string()),
            },
            Err(failure) => match &failure.error {
                ureq::Error::Status(401, _) => Call::Unknown,
                // Nobody was waiting for that answer any more.
                ureq::Error::Status(410, _) => Call::Heard(String::new()),
                ureq::Error::Status(status, _) => Call::Failed(format!("it answered {status}")),
                _ => Call::Failed(failure.to_string()),
            },
        }
    }
}

impl Relay {
    /// Opens the way for the account `token` signs in, as the computer
    /// `device` names. Each message that comes is given to `answer`, one
    /// after another, and `changed` is called when how it stands or who is
    /// using it may have.
    pub fn open(
        hub: &Hub,
        token: &str,
        device: &str,
        mut answer: impl FnMut(Value) -> Option<Value> + Send + 'static,
        changed: impl Fn() + Send + 'static,
    ) -> Result<Relay, String> {
        let line = Arc::new(Line {
            poll: hub.page("api/desk/poll/"),
            answer: hub.page("api/desk/answer/"),
            token: token.to_owned(),
            device: device.to_owned(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let state: Arc<Mutex<State>> = Arc::default();
        let relay = Relay {
            stop: Arc::clone(&stop),
            state: Arc::clone(&state),
            line: Arc::clone(&line),
        };
        let stands = move |standing: Standing| {
            let moved = state
                .lock()
                .is_ok_and(|mut state| std::mem::replace(&mut state.standing, standing) != standing);
            if moved {
                changed();
            }
        };
        let seen = Arc::clone(&relay.state);
        std::thread::Builder::new()
            .name("meatika web link".to_owned())
            .spawn(move || {
                let mut pause = Duration::from_secs(1);
                // The last thing done. The website hands it out again when
                // the answer did not reach it, and it is not done twice.
                let mut done: Option<(String, Value)> = None;
                while !stop.load(Ordering::Relaxed) {
                    let heard = match line.call(&line.poll, WAIT, &json!({ "device": line.device })) {
                        Call::Heard(text) => text,
                        Call::Unknown => {
                            log::warn!("web link: meatika.dev does not take the sign-in");
                            stands(Standing::SignedOut);
                            return;
                        }
                        Call::Failed(why) => {
                            if !stop.load(Ordering::Relaxed) {
                                log::info!("web link: meatika.dev was not reached: {why}");
                                stands(Standing::Lost);
                                rest(pause, &stop);
                                pause = (pause * 2).min(LONGEST_PAUSE);
                            }
                            continue;
                        }
                    };
                    pause = Duration::from_secs(1);
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    stands(Standing::On);
                    if heard.is_empty() {
                        continue;
                    }
                    let Ok(work) = serde_json::from_str::<Work>(&heard) else {
                        // A network's own sign-in page, say: not a reason
                        // to ask again at once, for ever.
                        stands(Standing::Lost);
                        rest(LONGEST_PAUSE, &stop);
                        continue;
                    };
                    let reply = match done.take() {
                        Some((id, reply)) if id == work.id => reply,
                        _ => {
                            if let Ok(mut state) = seen.lock() {
                                state.seen = Some(Seen {
                                    client: work.client.chars().filter(|c| !c.is_control()).take(40).collect(),
                                    at: Instant::now(),
                                });
                            }
                            answer(work.message).unwrap_or(Value::Null)
                        }
                    };
                    let body = json!({ "device": line.device, "id": work.id, "reply": reply });
                    if let Call::Failed(why) = line.call(&line.answer, SEND, &body) {
                        log::info!("web link: an answer did not reach meatika.dev: {why}");
                        rest(pause, &stop);
                    }
                    done = Some((work.id, reply));
                }
            })
            .map_err(|error| format!("could not start the web link: {error}"))?;
        Ok(relay)
    }

    /// How it stands.
    pub fn standing(&self) -> Standing {
        self.state.lock().map_or(Standing::Lost, |state| state.standing)
    }

    /// Who asked last, if anyone has.
    pub fn seen(&self) -> Option<Seen> {
        self.state.lock().ok()?.seen.clone()
    }
}

impl Drop for Relay {
    /// Says goodbye, so that the AI is told at once; waited for a moment
    /// only, since the window may be closing.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if self.standing() != Standing::On {
            return;
        }
        let line = Arc::clone(&self.line);
        let (said, heard) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new().name("meatika web link ends".to_owned()).spawn(move || {
            let _ = line.call(&line.poll, GOODBYE, &json!({ "device": line.device, "leaving": true }));
            let _ = said.send(());
        });
        let _ = heard.recv_timeout(GOODBYE);
    }
}

/// Waits for `pause`, or until told to stop.
fn rest(pause: Duration, stop: &AtomicBool) {
    let until = Instant::now() + pause;
    while !stop.load(Ordering::Relaxed) && Instant::now() < until {
        std::thread::sleep(TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};

    /// A website that answers each call with the next of `says`, and then
    /// with nothing to do; and what it was asked, as it comes.
    fn website(says: Vec<(u16, &'static str)>) -> (Hub, Receiver<(String, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let hub = Hub::at(&format!("http://{}", listener.local_addr().expect("an address")));
        let (asked, hears) = channel();
        std::thread::spawn(move || {
            let mut says = says.into_iter();
            for stream in listener.incoming() {
                let mut stream = stream.expect("a caller");
                let mut input = BufReader::new(stream.try_clone().expect("its other half"));
                let (mut first, mut length) = (String::new(), 0);
                input.read_line(&mut first).expect("a first line");
                loop {
                    let mut line = String::new();
                    input.read_line(&mut line).expect("a header");
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(said) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = said.trim().parse().expect("a length");
                    }
                }
                let mut body = vec![0; length];
                input.read_exact(&mut body).expect("a body");
                let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                let _ = asked.send((path, serde_json::from_slice(&body).expect("json")));
                let (status, text) = says.next().unwrap_or_else(|| {
                    std::thread::sleep(Duration::from_millis(50));
                    (204, "")
                });
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        (hub, hears)
    }

    const WORK: &str = r#"{"id":"w1","client":"Claude","message":{"method":"tools/call"}}"#;

    #[test]
    fn what_is_asked_is_done_once_and_its_answer_sent_until_it_arrives() {
        // The first answer meets a website that is down for a moment.
        let (hub, hears) = website(vec![(200, WORK), (502, ""), (200, WORK), (204, "")]);
        let times = Arc::new(Mutex::new(0));
        let counted = Arc::clone(&times);
        let relay = Relay::open(
            &hub,
            "t",
            "device-1",
            move |message| {
                *counted.lock().expect("a count") += 1;
                Some(json!({ "was": message["method"] }))
            },
            || {},
        )
        .expect("opens");
        let next = || hears.recv_timeout(Duration::from_secs(10)).expect("a call");
        assert_eq!(next(), ("/api/desk/poll/".to_owned(), json!({ "device": "device-1" })));
        let sent = json!({ "device": "device-1", "id": "w1", "reply": { "was": "tools/call" } });
        assert_eq!(next(), ("/api/desk/answer/".to_owned(), sent.clone()));
        assert_eq!(next().0, "/api/desk/poll/");
        assert_eq!(next(), ("/api/desk/answer/".to_owned(), sent));
        assert_eq!(next().0, "/api/desk/poll/");
        assert_eq!(*times.lock().expect("a count"), 1);
        assert_eq!(relay.seen().expect("seen").client, "Claude");
        assert_eq!(relay.standing(), Standing::On);
        drop(relay);
        // Its goodbye, after whichever wait was under way.
        let until = Instant::now() + Duration::from_secs(5);
        while next().1["leaving"] != true {
            assert!(Instant::now() < until, "it never said goodbye");
        }
    }

    #[test]
    fn a_sign_in_not_taken_ends_it() {
        let (hub, hears) = website(vec![(401, "")]);
        let relay = Relay::open(&hub, "t", "device-1", |_| None, || {}).expect("opens");
        hears.recv_timeout(Duration::from_secs(5)).expect("a call");
        let until = Instant::now() + Duration::from_secs(5);
        while relay.standing() != Standing::SignedOut && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(relay.standing(), Standing::SignedOut);
        assert!(hears.recv_timeout(Duration::from_millis(300)).is_err());
    }
}
