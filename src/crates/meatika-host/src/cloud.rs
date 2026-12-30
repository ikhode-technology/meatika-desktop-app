// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The Meatika account's services: the requests every feature that goes
//! to the Meatika API makes - the cloud voices, the Khmer captions, the
//! feedback, the GIF and sound libraries - with the sign-in kept by
//! [`crate::account`].
//!
//! Every call blocks: run it on a thread of its own, never the window's.
//! A failure is sorted into what the person can do about it ([`Failure`]):
//! sign in, top up, read what the API said, or check the connection.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use crate::account::{self, Hub, Store};
use crate::net::Trust;

const CONNECT: Duration = Duration::from_secs(15);
/// A read waits this long: an upload or a job's submission is answered
/// quickly; the work is polled for, never waited on in one request.
const READ: Duration = Duration::from_secs(120);

/// Why a request to the API did not do what it was for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Nobody is signed in, or the sign-in no longer works.
    SignedOut,
    /// The plan has ended and the tokens are frozen.
    Frozen,
    /// Not enough tokens for this.
    NoTokens,
    /// The API said no, in its own words when it gave some.
    Refused {
        /// The HTTP status.
        status: u16,
        /// The API's sentence, when it gave one a person can read.
        message: Option<String>,
    },
    /// No answer reached Meatika, or it could not be read; why, for the log.
    Unreached(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::SignedOut => out.write_str("not signed in"),
            Failure::Frozen => out.write_str("the plan has ended; its tokens are frozen"),
            Failure::NoTokens => out.write_str("not enough tokens"),
            Failure::Refused {
                status,
                message: Some(message),
            } => write!(out, "the API said no ({status}): {message}"),
            Failure::Refused {
                status,
                message: None,
            } => write!(out, "the API said no ({status})"),
            Failure::Unreached(why) => out.write_str(why),
        }
    }
}

impl From<Failure> for meatika_core::Halt {
    fn from(failure: Failure) -> Self {
        meatika_core::Halt::Failed(failure.to_string())
    }
}

/// One part of a multipart form.
pub enum Part<'a> {
    /// A text field.
    Text(&'a str, &'a str),
    /// A file: the field's name, the file name sent, its type, its bytes.
    File(&'a str, &'a str, &'a str, &'a [u8]),
}

/// The API, with the sign-in to send.
#[derive(Clone, Debug)]
pub struct Api {
    hub: Hub,
    token: Option<String>,
}

impl Api {
    /// The API as whoever is signed in on this machine; nobody, when
    /// nobody is.
    pub fn new(dirs: &crate::AppDirs) -> Api {
        Api {
            hub: Hub::new(),
            token: account::token(&Store::system(dirs)),
        }
    }

    /// The API at `hub`, sending `token`: for the tests' stand-in.
    pub fn at(hub: Hub, token: Option<&str>) -> Api {
        Api {
            hub,
            token: token.map(str::to_owned),
        }
    }

    /// Whether a sign-in is kept to send. Not whether it still works: the
    /// API says that, as [`Failure::SignedOut`].
    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    /// `path` on the API, or an absolute address as it is.
    pub fn url(&self, path: &str) -> String {
        // The API names its own files by the address it thinks it is at.
        let path = [
            "http://localhost:8000",
            "http://127.0.0.1:8000",
            "http://api.meatika.dev",
        ]
        .into_iter()
        .find_map(|at| path.strip_prefix(at).filter(|rest| rest.starts_with('/')))
        .unwrap_or(path);
        if path.starts_with("https://") || path.starts_with("http://") {
            path.to_owned()
        } else {
            format!("{}/{}", self.hub.base(), path.trim_start_matches('/'))
        }
    }

    /// GETs `path`; the body as text.
    pub fn get(&self, path: &str) -> Result<String, Failure> {
        let url = self.url(path);
        let sent = crate::net::get(&url, CONNECT, READ, Trust::System, &|request| {
            self.prepare(&url, request)
        });
        text(sent)
    }

    /// POSTs `pairs` as a form to `path`; the body as text.
    pub fn post_form(&self, path: &str, pairs: &[(&str, &str)]) -> Result<String, Failure> {
        let body = account::form(pairs);
        self.send(path, &|url| {
            crate::net::post_form(
                url,
                CONNECT,
                READ,
                Trust::System,
                &|request| self.prepare(url, request),
                &body,
            )
        })
    }

    /// POSTs `body` as JSON to `path`; the body as text.
    pub fn post_json(&self, path: &str, body: &str) -> Result<String, Failure> {
        self.send(path, &|url| {
            crate::net::post_json(
                url,
                CONNECT,
                READ,
                Trust::System,
                &|request| self.prepare(url, request),
                body,
            )
        })
    }

    /// Sends `message` to the website's feedback box: the website's, not
    /// the API's, so it goes without the sign-in, as anybody's would.
    pub fn feedback(&self, message: &str) -> Result<(), Failure> {
        let body = serde_json::json!({ "message": message }).to_string();
        self.post_json(&self.hub.page("api/feedback"), &body)
            .map(|_| ())
    }

    /// POSTs `parts` as `multipart/form-data` to `path`; the body as text.
    pub fn post_multipart(&self, path: &str, parts: &[Part]) -> Result<String, Failure> {
        let (kind, body) = multipart(parts);
        self.send(path, &|url| {
            crate::net::post_bytes(
                url,
                CONNECT,
                READ,
                Trust::System,
                &|request| self.prepare(url, request),
                &kind,
                &body,
            )
        })
    }

    /// PATCHes `path` with `parts` as `multipart/form-data`.
    pub fn patch_multipart(&self, path: &str, parts: &[Part]) -> Result<String, Failure> {
        let (kind, body) = multipart(parts);
        self.send(path, &|url| {
            crate::net::request_bytes(
                "PATCH",
                url,
                CONNECT,
                READ,
                Trust::System,
                &|request| self.prepare(url, request),
                Some((&kind, &body)),
            )
        })
    }

    /// DELETEs `path`.
    pub fn delete(&self, path: &str) -> Result<(), Failure> {
        self.send(path, &|url| {
            crate::net::request_bytes(
                "DELETE",
                url,
                CONNECT,
                READ,
                Trust::System,
                &|request| self.prepare(url, request),
                None,
            )
        })
        .map(|_| ())
    }

    /// PUTs `body` as plain bytes to `path`, as a part of an upload is.
    pub fn put_bytes(&self, path: &str, body: &[u8]) -> Result<String, Failure> {
        self.send(path, &|url| {
            crate::net::put_bytes(
                url,
                CONNECT,
                READ,
                Trust::System,
                &|request| self.prepare(url, request),
                "application/octet-stream",
                body,
            )
        })
    }

    /// `go` at `path`; the body as text. A server that answers with
    /// another address for the same request (a 307 or a 308, what a path
    /// with a slash too many or too few gets) is asked again there, body
    /// and all: ureq sends no body twice, and hands that empty answer back
    /// as if it were the one asked for. Only ever on the host asked first.
    fn send(
        &self,
        path: &str,
        go: &dyn Fn(&str) -> Result<ureq::Response, Box<crate::net::Failure>>,
    ) -> Result<String, Failure> {
        let url = self.url(path);
        let first = go(&url).map_err(failure)?;
        let answer = match first.header("Location").and_then(|to| moved(&url, to)) {
            Some(next) if matches!(first.status(), 307 | 308) => go(&next).map_err(failure)?,
            _ => first,
        };
        if answer.status() >= 300 {
            return Err(Failure::Refused {
                status: answer.status(),
                message: None,
            });
        }
        text(Ok(answer))
    }

    /// Downloads `path` (or an address) into `file`, the sign-in sent
    /// only to the API's own host. The content type the server named, for
    /// the caller to name the file by.
    pub fn download(&self, path: &str, file: &Path) -> Result<Option<String>, Failure> {
        let url = self.url(path);
        let sent = crate::net::get(&url, CONNECT, READ, Trust::System, &|request| {
            self.prepare(&url, request)
        });
        let response = sent.map_err(failure)?;
        let kind = response
            .header("Content-Type")
            .map(|kind| kind.split(';').next().unwrap_or(kind).trim().to_owned());
        let partial = file.with_extension("part");
        let mut out = std::fs::File::create(&partial)
            .map_err(|error| Failure::Unreached(format!("{}: {error}", partial.display())))?;
        std::io::copy(&mut response.into_reader(), &mut out)
            .map_err(|error| Failure::Unreached(format!("the download broke off: {error}")))?;
        drop(out);
        std::fs::rename(&partial, file)
            .map_err(|error| Failure::Unreached(format!("{}: {error}", file.display())))?;
        Ok(kind)
    }

    /// Whether `url` is on the API: the sign-in goes there and nowhere
    /// else - not to the website, not to a store a download is served
    /// from, not to a host whose name only starts like the API's.
    fn ours(&self, url: &str) -> bool {
        let base = self.hub.base().trim_end_matches('/');
        url == base || url.starts_with(&format!("{base}/"))
    }

    fn prepare(&self, url: &str, request: ureq::Request) -> ureq::Request {
        let request = request
            .set("User-Agent", &account::agent())
            .set("Accept", "application/json");
        match &self.token {
            Some(token) if self.ours(url) => {
                request.set("Authorization", &format!("Bearer {token}"))
            }
            _ => request,
        }
    }
}

/// Where a redirect of a request to `url` leads: the path `to` names, on
/// the host and by the scheme `url` was asked with. None for another host.
/// A server behind a proxy names itself by plain HTTP; it is not gone to
/// that way.
fn moved(url: &str, to: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let path = if to.starts_with('/') && !to.starts_with("//") {
        to
    } else {
        let (_, there) = to.split_once("//")?;
        there
            .strip_prefix(host)
            .filter(|path| path.starts_with('/'))?
    };
    Some(format!("{scheme}://{host}{path}"))
}

/// A response's body as text, or the failure it was.
fn text(sent: Result<ureq::Response, Box<crate::net::Failure>>) -> Result<String, Failure> {
    let mut body = String::new();
    sent.map_err(failure)?
        .into_reader()
        .take(64 * 1024 * 1024)
        .read_to_string(&mut body)
        .map_err(|error| Failure::Unreached(format!("the answer could not be read: {error}")))?;
    Ok(body)
}

/// A failed request, sorted.
fn failure(failed: Box<crate::net::Failure>) -> Failure {
    let crate::net::Failure { error, cause, .. } = *failed;
    match error {
        ureq::Error::Status(status, response) => {
            sorted(status, &response.into_string().unwrap_or_default())
        }
        other => Failure::Unreached(format!(
            "the API did not answer: {}: {other}",
            cause.describe()
        )),
    }
}

/// What a refusal with `status` and `body` means, as the website reads it.
pub fn sorted(status: u16, body: &str) -> Failure {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let detail = &value["detail"];
    let code = detail["code"]
        .as_str()
        .or_else(|| value["code"].as_str())
        .unwrap_or_default();
    if code == "subscription_expired" || detail.get("tokens_frozen").is_some() {
        return Failure::Frozen;
    }
    if status == 402 {
        return Failure::NoTokens;
    }
    if status == 401 {
        return Failure::SignedOut;
    }
    Failure::Refused {
        status,
        message: account::message(body),
    }
}

/// `parts` as a multipart body, and the content type that names its
/// boundary.
fn multipart(parts: &[Part]) -> (String, Vec<u8>) {
    let boundary = format!(
        "meatika-{:016x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos() as u64)
    );
    let mut body = Vec::new();
    let quoted = |text: &str| text.replace(['"', '\r', '\n'], "_");
    for part in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match part {
            Part::Text(name, value) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"\r\n\r\n",
                        quoted(name)
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(value.as_bytes());
            }
            Part::File(name, file, kind, bytes) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n\
                         Content-Type: {kind}\r\n\r\n",
                        quoted(name),
                        quoted(file)
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(bytes);
            }
        }
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_sorted_as_the_website_sorts_it() {
        assert_eq!(
            sorted(
                403,
                r#"{"detail":{"code":"subscription_expired","message":"x"}}"#
            ),
            Failure::Frozen
        );
        assert_eq!(
            sorted(400, r#"{"detail":{"tokens_frozen":12}}"#),
            Failure::Frozen
        );
        assert_eq!(
            sorted(402, r#"{"detail":"Not enough tokens"}"#),
            Failure::NoTokens
        );
        assert_eq!(sorted(401, "{}"), Failure::SignedOut);
        assert_eq!(
            sorted(422, r#"{"detail":"Text is too long."}"#),
            Failure::Refused {
                status: 422,
                message: Some("Text is too long.".to_owned())
            }
        );
        assert_eq!(
            sorted(500, "oops"),
            Failure::Refused {
                status: 500,
                message: None
            }
        );
    }

    #[test]
    fn a_multipart_body_carries_its_fields_and_files_between_boundaries() {
        let (kind, body) = multipart(&[
            Part::Text("transcript", "សួស្តី"),
            Part::File("audio", "speech.wav", "audio/wav", b"RIFF"),
        ]);
        let boundary = kind
            .strip_prefix("multipart/form-data; boundary=")
            .expect("a boundary");
        let body = String::from_utf8(body).expect("text");
        assert!(body.starts_with(&format!("--{boundary}\r\n")));
        assert!(body.contains("name=\"transcript\"\r\n\r\nសួស្តី\r\n"));
        assert!(body.contains(
            "name=\"audio\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF\r\n"
        ));
        assert!(body.ends_with(&format!("--{boundary}--\r\n")));
    }

    #[test]
    fn a_path_is_on_the_api_and_an_address_is_kept() {
        let api = Api::at(Hub::at("http://127.0.0.1:9"), None);
        assert_eq!(api.url("/tts/voices"), "http://127.0.0.1:9/tts/voices");
        assert_eq!(api.url("tts/voices"), "http://127.0.0.1:9/tts/voices");
        assert_eq!(
            api.url("https://cdn.example/a.mp3"),
            "https://cdn.example/a.mp3"
        );
        // Its own files, named by where it thinks it is.
        let api = Api::at(Hub::at("https://api.meatika.dev"), None);
        for at in [
            "http://127.0.0.1:8000",
            "http://localhost:8000",
            "http://api.meatika.dev",
            "https://api.meatika.dev",
        ] {
            assert_eq!(
                api.url(&format!("{at}/static/a.png")),
                "https://api.meatika.dev/static/a.png"
            );
        }
        assert!(!api.signed_in());
    }

    #[test]
    fn a_redirect_is_followed_on_the_host_asked_and_nowhere_else() {
        let asked = "https://api.meatika.dev/tts/voices/custom/";
        let there = Some("https://api.meatika.dev/tts/voices/custom".to_owned());
        assert_eq!(moved(asked, "/tts/voices/custom"), there);
        assert_eq!(moved(asked, "http://api.meatika.dev/tts/voices/custom"), there);
        assert_eq!(moved(asked, "https://elsewhere.example/x"), None);
        assert_eq!(moved(asked, "//elsewhere.example/x"), None);
        assert_eq!(moved(asked, "https://api.meatika.dev.example.com/x"), None);
    }

    /// Answers one connection after another with `answers`, and hands back
    /// what each asked.
    fn server(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let served = std::thread::spawn(move || {
            answers
                .into_iter()
                .map(|answer| {
                    let (mut stream, _) = listener.accept().expect("a caller");
                    let mut heard = Vec::new();
                    let mut chunk = [0_u8; 4096];
                    loop {
                        let count = stream.read(&mut chunk).expect("a request");
                        heard.extend_from_slice(&chunk[..count]);
                        let text = String::from_utf8_lossy(&heard).into_owned();
                        let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                            let length = head
                                .lines()
                                .find_map(|line| line.strip_prefix("Content-Length: "))
                                .and_then(|length| length.parse().ok())
                                .unwrap_or(0);
                            body.len() >= length
                        });
                        if whole || count == 0 {
                            stream.write_all(answer.as_bytes()).expect("answers");
                            return text;
                        }
                    }
                })
                .collect()
        });
        (base, served)
    }

    #[test]
    fn an_upload_sent_elsewhere_goes_there_whole() {
        let empty = "Content-Length: 0\r\nConnection: close\r\n\r\n";
        let (base, served) = server(vec![
            format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: /voices\r\n{empty}"),
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n{\"id\":\"a\"}"
                .to_owned(),
        ]);
        let api = Api::at(Hub::at(&base), Some("kept"));
        let parts = [Part::File("audio", "a.wav", "audio/wav", b"RIFF-sound")];
        assert_eq!(
            api.post_multipart("/voices/", &parts),
            Ok(r#"{"id":"a"}"#.to_owned())
        );
        let asked = served.join().expect("served");
        assert!(asked[1].starts_with("POST /voices HTTP"), "{}", asked[1]);
        assert!(asked[1].contains("RIFF-sound"));
        assert!(asked[1].contains("Authorization: Bearer kept"));

        // One that leads away is a refusal, not an empty success.
        let (base, served) = server(vec![format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: https://elsewhere.example/x\r\n{empty}"
        )]);
        assert_eq!(
            Api::at(Hub::at(&base), None).post_multipart("/voices/", &parts),
            Err(Failure::Refused {
                status: 307,
                message: None
            })
        );
        served.join().expect("served");
    }

    #[test]
    fn the_sign_in_goes_to_the_api_and_nowhere_else() {
        let api = Api::at(Hub::at("https://api.meatika.dev"), Some("t"));
        assert!(api.ours("https://api.meatika.dev/tts/voices"));
        assert!(!api.ours("https://api.meatika.dev.example.com/x"));
        assert!(!api.ours("https://meatika.dev/api/feedback"));
        assert!(!api.ours("https://cdn.example.com/a.wav"));
    }
}
