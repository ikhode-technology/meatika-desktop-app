// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Signing Meatika in to the Meatika account, and who it says is signed in.
//!
//! The account is the website's: the Meatika API (`api.meatika.dev`) keeps
//! it, and a sign-in is the API's bearer token. Meatika never sees a Google
//! password. It opens the browser on Google's own sign-in, which comes back
//! to a port on this machine (RFC 8252's loopback, with PKCE); Google's
//! answer is turned into an identity token here and into a Meatika sign-in
//! by the API ([`Hub::google`]). Email and password go to the API directly
//! ([`Hub::password`]). The sign-in is kept in the system's store for
//! secrets ([`Store`]) and sent with each request after. [`sign_in`] runs
//! the browser's half on a thread of its own and says how it went.
//!
//! Signing in is never needed to edit: everything on this computer works
//! without it. It is what the account's own services - the voices, the
//! captions, the balance - are reached with.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::net::{Failure, Trust};

/// Where the API is.
const API: &str = "https://api.meatika.dev";

/// Where the website is: the account menu's page.
const SITE: &str = "https://meatika.dev";

/// Google's sign-in page and the address its answer is exchanged at.
const GOOGLE_AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";

/// The Google client Meatika's desktop apps sign in as: an installed-app
/// client, the same as the Electron shell's. Neither is kept in the source:
/// a release build is given them as `MEATIKA_GOOGLE_CLIENT_ID` and
/// `MEATIKA_GOOGLE_CLIENT_SECRET` (see README), and either can be set at run
/// time instead. A build with neither offers email sign-in only.
const GOOGLE_CLIENT_ID: &str = match option_env!("MEATIKA_GOOGLE_CLIENT_ID") {
    Some(id) => id,
    None => "",
};
const GOOGLE_CLIENT_SECRET: &str = match option_env!("MEATIKA_GOOGLE_CLIENT_SECRET") {
    Some(secret) => secret,
    None => "",
};

/// How long the browser has to come back.
const LASTS: Duration = Duration::from_secs(5 * 60);

const CONNECT: Duration = Duration::from_secs(15);
const READ: Duration = Duration::from_secs(20);

/// The account's servers: the API, the website, and Google's token
/// endpoint.
#[derive(Clone, Debug)]
pub struct Hub {
    base: String,
    site: String,
    google_token: String,
    client_id: String,
    client_secret: String,
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new()
    }
}

/// `name` from the environment, when it is an address.
fn address(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|base| base.trim().trim_end_matches('/').to_owned())
        .filter(|base| base.starts_with("http://") || base.starts_with("https://"))
}

impl Hub {
    /// The real servers, or the ones `MEATIKA_API` and `MEATIKA_SITE` name:
    /// a copy on this machine, for whoever is building it.
    pub fn new() -> Hub {
        let text = |name: &str, built: &str| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| built.to_owned())
        };
        Hub {
            base: address("MEATIKA_API").unwrap_or_else(|| API.to_owned()),
            site: address("MEATIKA_SITE").unwrap_or_else(|| SITE.to_owned()),
            google_token: GOOGLE_TOKEN.to_owned(),
            client_id: text("MEATIKA_GOOGLE_CLIENT_ID", GOOGLE_CLIENT_ID),
            client_secret: text("MEATIKA_GOOGLE_CLIENT_SECRET", GOOGLE_CLIENT_SECRET),
        }
    }

    /// Every server at `base`, with no slash at its end: Google's token
    /// endpoint at `base/google/token`. For the tests' stand-in.
    pub fn at(base: &str) -> Hub {
        let base = base.trim_end_matches('/').to_owned();
        Hub {
            site: base.clone(),
            google_token: format!("{base}/google/token"),
            base,
            client_id: "client".to_owned(),
            client_secret: "secret".to_owned(),
        }
    }

    /// Where the API is, with no slash at its end.
    pub(crate) fn base(&self) -> &str {
        &self.base
    }

    /// The website's page at `path`, for what the app sends people there
    /// to do: make an account, reset a password.
    pub fn page(&self, path: &str) -> String {
        format!("{}/{}", self.site, path.trim_start_matches('/'))
    }

    /// Google's sign-in page for this client, answering to `redirect`.
    pub fn google_link(&self, redirect: &str, challenge: &str, state: &str) -> String {
        let query = [
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", redirect),
            ("response_type", "code"),
            ("scope", "openid email profile"),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("state", state),
            ("prompt", "select_account"),
        ];
        format!("{GOOGLE_AUTH}?{}", form(&query))
    }

    /// Google's identity token for the `code` its sign-in came back with.
    pub fn exchange(&self, code: &str, verifier: &str, redirect: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Tokens {
            id_token: Option<String>,
        }
        let body = form(&[
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.client_secret.as_str()),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect),
            ("grant_type", "authorization_code"),
        ]);
        let text = match self.send(&self.google_token, None, Body::Form(&body)) {
            Ok(text) => text,
            Err(Refusal::Said { status, body, .. }) => {
                return Err(format!(
                    "Google would not exchange the sign-in ({status}): {}",
                    said(&body)
                ));
            }
            Err(Refusal::Unreached(why)) => return Err(why),
        };
        serde_json::from_str::<Tokens>(&text)
            .map_err(|error| format!("Google's answer could not be read: {error}"))?
            .id_token
            .ok_or_else(|| "Google's answer had no identity token".to_owned())
    }

    /// The Meatika sign-in for Google's identity token.
    pub fn google(&self, id_token: &str) -> Result<String, Ending> {
        let body = serde_json::json!({ "id_token": id_token }).to_string();
        let url = format!("{}/auth/google/desktop/login", self.base);
        match self.send(&url, None, Body::Json(&body)) {
            Ok(text) => access_token(&text).map_err(Ending::Failed),
            Err(Refusal::Said {
                status: 403, body, ..
            }) if suspended(&body) => Err(Ending::Suspended),
            Err(Refusal::Said { status, body, .. }) => Err(Ending::Failed(format!(
                "the API would not sign in with Google ({status}): {}",
                said(&body)
            ))),
            Err(Refusal::Unreached(why)) => Err(Ending::Failed(why)),
        }
    }

    /// The Meatika sign-in for an email and a password. A refusal the
    /// person should read - a wrong password, an email not yet verified -
    /// is [`Password::Refused`] with the API's own words.
    pub fn password(&self, email: &str, password: &str) -> Result<String, Password> {
        let body = serde_json::json!({ "email": email.trim(), "password": password }).to_string();
        let url = format!("{}/auth/login", self.base);
        match self.send(&url, None, Body::Json(&body)) {
            Ok(text) => access_token(&text).map_err(Password::Failed),
            Err(Refusal::Said { status, body, .. }) if (400..500).contains(&status) => {
                Err(Password::Refused {
                    status,
                    message: message(&body),
                })
            }
            Err(Refusal::Said { status, body, .. }) => Err(Password::Failed(format!(
                "the API would not sign in ({status}): {}",
                said(&body)
            ))),
            Err(Refusal::Unreached(why)) => Err(Password::Failed(why)),
        }
    }

    /// Who `token` signs in, or `None` when it no longer signs anyone in:
    /// it ran out, or the person signed out everywhere. An error is the
    /// API not answering, which says nothing about the sign-in.
    pub fn me(&self, token: &str) -> Result<Option<Person>, String> {
        #[derive(Deserialize)]
        struct User {
            #[serde(default)]
            name: String,
            #[serde(default)]
            email: String,
            picture: Option<String>,
            /// A decimal, as a string; a number from an older API.
            #[serde(default)]
            tokens: Option<serde_json::Value>,
        }
        let url = format!("{}/auth/me", self.base);
        let agent = agent();
        let sent = crate::net::get(&url, CONNECT, READ, Trust::System, &|request| {
            request
                .set("User-Agent", &agent)
                .set("Accept", "application/json")
                .set("Authorization", &format!("Bearer {token}"))
        });
        match sent.map_err(refusal) {
            Ok(response) => {
                let text = response
                    .into_string()
                    .map_err(|error| format!("the API's answer could not be read: {error}"))?;
                let user: User = serde_json::from_str(&text)
                    .map_err(|error| format!("the API's answer could not be read: {error}"))?;
                Ok(Some(Person {
                    name: user.name,
                    username: user.email,
                    picture: user.picture.filter(|picture| !picture.is_empty()),
                    profile: self.site.clone(),
                    publishes: false,
                    tokens: user.tokens.and_then(|tokens| match tokens {
                        serde_json::Value::String(text) => Some(text),
                        serde_json::Value::Number(number) => Some(number.to_string()),
                        _ => None,
                    }),
                }))
            }
            // Only the API's own word ends a sign-in. A 401 from something
            // standing in front of it - a gateway while it is down, a
            // network's sign-in page - says nothing about this one, and
            // must not sign everybody out.
            Err(Refusal::Said {
                status: 401, body, ..
            }) if from_the_api(&body) => Ok(None),
            Err(Refusal::Said { status, body, .. }) => Err(format!(
                "the API would not say who is signed in ({status}): {}",
                said(&body)
            )),
            Err(Refusal::Unreached(why)) => Err(why),
        }
    }

    /// Ends `token`'s sign-in on the API. One that already signs nobody in
    /// is ended as far as anyone can tell.
    pub fn sign_out(&self, token: &str) -> Result<(), String> {
        let url = format!("{}/auth/logout", self.base);
        match self.send(&url, Some(token), Body::Json("{}")) {
            Ok(_) | Err(Refusal::Said { status: 401, .. }) => Ok(()),
            Err(Refusal::Said { status, body, .. }) => Err(format!(
                "the API would not sign this app out ({status}): {}",
                said(&body)
            )),
            Err(Refusal::Unreached(why)) => Err(why),
        }
    }

    fn send(&self, url: &str, token: Option<&str>, body: Body) -> Result<String, Refusal> {
        let agent = agent();
        let bearer = token.map(|token| format!("Bearer {token}"));
        let prepare = |request: ureq::Request| {
            let request = request
                .set("User-Agent", &agent)
                .set("Accept", "application/json");
            match &bearer {
                Some(bearer) => request.set("Authorization", bearer),
                None => request,
            }
        };
        let sent = match body {
            Body::Json(body) => {
                crate::net::post_json(url, CONNECT, READ, Trust::System, &prepare, body)
            }
            Body::Form(body) => {
                crate::net::post_form(url, CONNECT, READ, Trust::System, &prepare, body)
            }
        };
        sent.map_err(refusal)?
            .into_string()
            .map_err(|error| Refusal::Unreached(format!("the answer could not be read: {error}")))
    }
}

/// A body to post, and how it is written.
enum Body<'a> {
    Json(&'a str),
    Form(&'a str),
}

/// How a sign-in with a password did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Password {
    /// The API said no, for a reason the person can act on.
    Refused {
        /// The HTTP status it said no with.
        status: u16,
        /// The API's own sentence, when it gave one a person can read.
        message: Option<String>,
    },
    /// Something went wrong on the way; what, for the log.
    Failed(String),
}

/// A request that was not granted.
enum Refusal {
    /// The server answered, with a status that is not a yes.
    Said { status: u16, body: String },
    /// No answer reached Meatika; why, for a person.
    Unreached(String),
}

fn refusal(failure: Box<Failure>) -> Refusal {
    let Failure {
        error,
        cause,
        proxy,
    } = *failure;
    match error {
        ureq::Error::Status(status, response) => Refusal::Said {
            status,
            body: response.into_string().unwrap_or_default(),
        },
        other => {
            let through = proxy
                .map(|proxy| format!(" (through the proxy {proxy})"))
                .unwrap_or_default();
            Refusal::Unreached(format!(
                "the server did not answer: {}{through}: {other}",
                cause.describe()
            ))
        }
    }
}

/// The sign-in in an API answer: `{"access_token": …, "token_type": …}`.
fn access_token(text: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Session {
        access_token: String,
    }
    serde_json::from_str::<Session>(text)
        .map(|session| session.access_token)
        .map_err(|error| format!("the API's sign-in could not be read: {error}"))
}

/// Whether a 401's body is the API's own: FastAPI's `{"detail": …}`.
fn from_the_api(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body).is_ok_and(|value| value.get("detail").is_some())
}

/// Whether a 403 says the account is suspended.
fn suspended(body: &str) -> bool {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let code = value["detail"]["code"]
        .as_str()
        .or_else(|| value["code"].as_str())
        .unwrap_or_default();
    code.eq_ignore_ascii_case("account_suspended") || code.eq_ignore_ascii_case("suspended")
}

/// The sentence the API gave, when it gave one a person can read: a
/// string `detail`, or a `detail` with a `message`. FastAPI's lists of
/// field errors are not one.
pub(crate) fn message(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let detail = &value["detail"];
    detail
        .as_str()
        .or_else(|| detail["message"].as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// What went wrong, out of a refusal's body, for the log.
fn said(body: &str) -> String {
    message(body)
        .or_else(|| {
            let value: serde_json::Value = serde_json::from_str(body).ok()?;
            ["error_description", "error", "message"]
                .iter()
                .find_map(|key| value[key].as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| body.chars().take(200).collect())
}

/// How Meatika names itself to the servers.
pub(crate) fn agent() -> String {
    format!("Meatika/{}", env!("CARGO_PKG_VERSION"))
}

/// `pairs` as `application/x-www-form-urlencoded`.
pub(crate) fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `text` with everything but the unreserved characters percent-encoded.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A query's value decoded: `+` is a space, `%2F` a slash. A broken escape
/// is kept as it was written.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'+' => out.push(b' '),
            b'%' if at + 2 < bytes.len() => {
                let digits = std::str::from_utf8(&bytes[at + 1..at + 3])
                    .ok()
                    .filter(|digits| digits.bytes().all(|digit| digit.is_ascii_hexdigit()));
                match digits.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        at += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `query`'s value for `key`, decoded.
fn value(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        (name == key).then(|| decode(value))
    })
}

/// `bytes` random bytes, as base64url with no padding.
fn random(bytes: usize) -> Result<String, String> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer)
        .map_err(|error| format!("no randomness to sign in with: {error}"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buffer))
}

/// PKCE's challenge for `verifier`: its SHA-256, as base64url.
fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A sign-in page open in the browser, waiting for it to come back.
#[derive(Clone, Debug)]
pub struct Code {
    /// A code to read out, when the sign-in has one. Google's has none.
    pub code: String,
    /// The site the browser is on, as a person reads it.
    pub page: String,
    /// The page to open in the browser.
    pub link: String,
    /// How long the browser has to come back.
    pub lasts: Duration,
    /// How often to look whether it has.
    pub every: Duration,
}

/// What the browser said when it came back.
#[derive(Debug, PartialEq, Eq)]
enum Back {
    /// Signed in with Google: the code to exchange.
    Code(String),
    /// Google said no; its reason.
    Refused(String),
}

/// Reads one request the browser sent to the loopback port, answers it
/// with a page to read, and says what it brought: `None` for a request
/// that is not the sign-in's (an icon, a stray tab, another state).
fn hear(stream: TcpStream, state: &str) -> Option<Back> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    // The headers are read through so the browser is not cut off mid-send.
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
            break;
        }
    }
    let target = line.split_whitespace().nth(1).unwrap_or_default();
    let query = target.split_once('?').map_or("", |(_, query)| query);
    let back = if value(query, "state").as_deref() != Some(state) {
        None
    } else if let Some(error) = value(query, "error") {
        Some(Back::Refused(error))
    } else {
        value(query, "code")
            .filter(|code| !code.is_empty())
            .map(Back::Code)
    };
    let (title, text) = match &back {
        Some(Back::Code(_)) => (
            "You're signed in",
            "You can close this tab and go back to Meatika.",
        ),
        Some(Back::Refused(_)) => (
            "Sign-in cancelled",
            "You can close this tab and try again from Meatika.",
        ),
        None => ("Meatika", "Nothing to do here. You can close this tab."),
    };
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Meatika</title>\
         <style>body{{margin:0;min-height:100vh;display:flex;align-items:center;\
         justify-content:center;font-family:system-ui,sans-serif;background:#fff}}\
         h1{{font-size:20px;color:#1a1a1a;margin:0 0 8px}}p{{font-size:14px;color:#606060;margin:0}}\
         </style></head><body><div><h1>{title}</h1><p>{text}</p></div></body></html>"
    );
    let mut stream = reader.into_inner();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.flush();
    back
}

/// Who is signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    /// Their name, as they wrote it.
    pub name: String,
    /// Their name on the Hub, as its addresses spell it.
    pub username: String,
    /// Their picture's address, when they have one.
    pub picture: Option<String>,
    /// Their page on the Hub.
    pub profile: String,
    /// Whether they may publish to the Hub's library.
    pub publishes: bool,
    /// The account's tokens, as the API writes the number, when it said.
    pub tokens: Option<String>,
}

/// Where the sign-in is kept between launches: the system's own store for
/// secrets where it has one every machine can be counted on to run (the
/// Keychain on a Mac, Credential Manager on Windows), and elsewhere a file
/// only this account can read. Linux's secret service is not counted on: a
/// desktop without a keyring running has none, and a sign-in that works on
/// one Linux machine and not the next is worse than a file that is the
/// same on all of them.
#[derive(Clone, Debug)]
pub enum Store {
    /// The system's store.
    #[cfg(any(target_os = "macos", windows))]
    System,
    /// This file.
    File(PathBuf),
}

/// The name the sign-in is kept under in the system's store.
#[cfg(any(target_os = "macos", windows))]
const KEPT_AS: &str = "app.meatika.editor.hub";

impl Store {
    /// The store for this machine; `dirs` is where the file goes on a
    /// system kept in one.
    pub fn system(dirs: &crate::AppDirs) -> Store {
        #[cfg(any(target_os = "macos", windows))]
        {
            let _ = dirs;
            Store::System
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            Store::File(dirs.config.join("hub-sign-in"))
        }
    }

    /// Keeps `token`, over any kept before.
    pub fn save(&self, token: &str) -> Result<(), String> {
        match self {
            #[cfg(any(target_os = "macos", windows))]
            Store::System => system::save(token),
            Store::File(path) => {
                if let Some(folder) = path.parent() {
                    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
                }
                write_private(path, token).map_err(|error| error.to_string())
            }
        }
    }

    /// The sign-in kept, if one is.
    pub fn load(&self) -> Option<String> {
        let token = match self {
            #[cfg(any(target_os = "macos", windows))]
            Store::System => system::load()?,
            Store::File(path) => std::fs::read_to_string(path).ok()?,
        };
        let token = token.trim();
        (!token.is_empty()).then(|| token.to_owned())
    }

    /// Forgets the sign-in kept.
    pub fn forget(&self) {
        match self {
            #[cfg(any(target_os = "macos", windows))]
            Store::System => system::forget(),
            Store::File(path) => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Writes `text` to `path` as a file only this account can read, from the
/// moment it exists.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        // A file that was already there keeps the mode it had.
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

#[cfg(target_os = "macos")]
mod system {
    use super::KEPT_AS;
    use security_framework::passwords;

    const ACCOUNT: &str = "sign-in";

    pub(super) fn save(token: &str) -> Result<(), String> {
        passwords::set_generic_password(KEPT_AS, ACCOUNT, token.as_bytes())
            .map_err(|error| format!("the Keychain would not keep the sign-in: {error}"))
    }

    pub(super) fn load() -> Option<String> {
        let bytes = passwords::get_generic_password(KEPT_AS, ACCOUNT).ok()?;
        String::from_utf8(bytes).ok()
    }

    pub(super) fn forget() {
        let _ = passwords::delete_generic_password(KEPT_AS, ACCOUNT);
    }
}

#[cfg(windows)]
mod system {
    use super::KEPT_AS;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn save(token: &str) -> Result<(), String> {
        let mut target = wide(KEPT_AS);
        let mut user = wide("Meatika");
        let mut blob = token.as_bytes().to_vec();
        let size = u32::try_from(blob.len()).map_err(|_| "the sign-in is too long".to_owned())?;
        // SAFETY: CREDENTIALW is plain data, and all-zero is its empty value.
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.UserName = user.as_mut_ptr();
        credential.CredentialBlobSize = size;
        credential.CredentialBlob = blob.as_mut_ptr();
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        // SAFETY: every pointer in `credential` is to a buffer that outlives
        // the call, and the strings end in a zero.
        let kept = unsafe { CredWriteW(&credential, 0) };
        if kept == 0 {
            return Err(format!(
                "Windows would not keep the sign-in: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub(super) fn load() -> Option<String> {
        let target = wide(KEPT_AS);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` ends in a zero and `found` is written only on
        // success, with a buffer CredFree releases.
        let read = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
        if read == 0 || found.is_null() {
            return None;
        }
        // SAFETY: on success `found` points at a credential whose blob is
        // `CredentialBlobSize` bytes; it is copied before the buffer goes.
        let token = unsafe {
            let credential = &*found;
            let bytes = if credential.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                )
                .to_vec()
            };
            CredFree(found.cast());
            bytes
        };
        String::from_utf8(token).ok()
    }

    pub(super) fn forget() {
        let target = wide(KEPT_AS);
        // SAFETY: `target` ends in a zero.
        unsafe {
            CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }
}

/// How a sign-in is going, as [`sign_in`] says it.
#[derive(Clone, Debug)]
pub enum Progress {
    /// The page to open in the browser.
    Code(Code),
    /// Signed in, as this person.
    SignedIn(Person),
    /// It ended without a sign-in.
    Ended(Ending),
}

/// Why a sign-in ended without one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The person closed it here.
    Cancelled,
    /// The person said no in the browser.
    Denied,
    /// The browser did not come back in time.
    Expired,
    /// The account is suspended.
    Suspended,
    /// Something went wrong; what, for the log and for a person.
    Failed(String),
}

/// A sign-in under way. Dropping it cancels it.
pub struct SignIn {
    cancelled: Arc<AtomicBool>,
}

impl SignIn {
    /// Stops waiting. [`Ending::Cancelled`] follows, unless it had ended.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Signs in with Google on a thread of its own: opens a port for the
/// browser to come back to, says the page to open, waits for it, turns its
/// answer into a Meatika sign-in, keeps that in `store` and says who it is.
/// `said` is called on that thread, with the page first and how it ended
/// last.
pub fn sign_in(
    hub: Hub,
    store: Store,
    said: impl Fn(Progress) + Send + 'static,
) -> Result<SignIn, String> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    std::thread::Builder::new()
        .name("meatika sign-in".to_owned())
        .spawn(move || {
            let ended = match run(&hub, &store, &flag, &said) {
                Ok(person) => Progress::SignedIn(person),
                Err(ending) => {
                    match &ending {
                        Ending::Failed(why) => log::warn!("account: the sign-in failed: {why}"),
                        other => log::info!("account: the sign-in ended: {other:?}"),
                    }
                    Progress::Ended(ending)
                }
            };
            said(ended);
        })
        .map_err(|error| format!("could not start the sign-in: {error}"))?;
    Ok(SignIn { cancelled })
}

fn run(
    hub: &Hub,
    store: &Store,
    cancelled: &AtomicBool,
    said: &dyn Fn(Progress),
) -> Result<Person, Ending> {
    if hub.client_id.is_empty() {
        return Err(Ending::Failed(
            "this build has no Google client; sign in with email instead".to_owned(),
        ));
    }
    let failed = |error: std::io::Error| Ending::Failed(format!("the sign-in port: {error}"));
    // 127.0.0.1 and not localhost: Google matches the address it was given
    // letter for letter, and localhost may be ::1 on this machine.
    let listener = TcpListener::bind("127.0.0.1:0").map_err(failed)?;
    listener.set_nonblocking(true).map_err(failed)?;
    let port = listener.local_addr().map_err(failed)?.port();
    let redirect = format!("http://127.0.0.1:{port}");
    let verifier = random(32).map_err(Ending::Failed)?;
    let state = random(16).map_err(Ending::Failed)?;
    let link = hub.google_link(&redirect, &challenge(&verifier), &state);
    said(Progress::Code(Code {
        code: String::new(),
        page: "accounts.google.com".to_owned(),
        link,
        lasts: LASTS,
        every: Duration::from_millis(100),
    }));
    let until = Instant::now() + LASTS;
    let code = loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(Ending::Cancelled);
        }
        if Instant::now() >= until {
            return Err(Ending::Expired);
        }
        match listener.accept() {
            Ok((stream, _)) => match hear(stream, &state) {
                Some(Back::Code(code)) => break code,
                Some(Back::Refused(why)) if why == "access_denied" => {
                    return Err(Ending::Denied);
                }
                Some(Back::Refused(why)) => {
                    return Err(Ending::Failed(format!("Google said: {why}")));
                }
                None => {}
            },
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(failed(error)),
        }
    };
    drop(listener);
    let id_token = hub
        .exchange(&code, &verifier, &redirect)
        .map_err(Ending::Failed)?;
    let token = hub.google(&id_token)?;
    keep(hub, store, cancelled, token)
}

/// Keeps a sign-in the API gave and says who it is for.
fn keep(hub: &Hub, store: &Store, cancelled: &AtomicBool, token: String) -> Result<Person, Ending> {
    if cancelled.load(Ordering::Relaxed) {
        // Signed in as it was closed here: the API is told it is not wanted.
        let _ = hub.sign_out(&token);
        return Err(Ending::Cancelled);
    }
    store.save(&token).map_err(Ending::Failed)?;
    match hub.me(&token) {
        Ok(Some(person)) => {
            log::info!("account: signed in");
            Ok(person)
        }
        Ok(None) => {
            store.forget();
            Err(Ending::Failed(
                "the API gave a sign-in and then would not take it".to_owned(),
            ))
        }
        Err(why) => Err(Ending::Failed(why)),
    }
}

/// Signs in with an email and a password, here and now: on the caller's
/// thread, so not on the window's. Kept in `store` as a Google sign-in is.
pub fn sign_in_with_password(
    hub: &Hub,
    store: &Store,
    email: &str,
    password: &str,
) -> Result<Person, Password> {
    let token = hub.password(email, password)?;
    keep(hub, store, &AtomicBool::new(false), token).map_err(|ending| match ending {
        Ending::Failed(why) => Password::Failed(why),
        other => Password::Failed(format!("{other:?}")),
    })
}

/// The sign-in kept, for the account's services to send. `None` when
/// nobody is signed in.
pub fn token(store: &Store) -> Option<String> {
    store.load()
}

/// Who the kept sign-in is for, asked of the API: `Ok(None)` when nobody is
/// signed in, with a sign-in the API no longer takes forgotten. An error is
/// the API not answering; the sign-in is kept for the next try.
pub fn signed_in(hub: &Hub, store: &Store) -> Result<Option<Person>, String> {
    let Some(token) = store.load() else {
        return Ok(None);
    };
    let person = hub.me(&token)?;
    if person.is_none() {
        log::info!("account: the API no longer takes the kept sign-in; signed out");
        store.forget();
    }
    Ok(person)
}

/// Signs out: the sign-in is forgotten here whatever the API says, and the
/// API is told when it can be reached.
pub fn sign_out(hub: &Hub, store: &Store) {
    let Some(token) = store.load() else {
        return;
    };
    store.forget();
    if let Err(why) = hub.sign_out(&token) {
        log::info!("account: signed out here; the API was not told: {why}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::Mutex;
    use std::sync::mpsc;

    /// One request the stand-in Hub was sent.
    #[derive(Clone, Debug)]
    struct Asked {
        line: String,
        bearer: Option<String>,
        body: String,
    }

    /// A stand-in Hub: answers each request with the next of `answers`, a
    /// status, extra header lines and a body, and keeps what it was sent.
    fn hub(answers: Vec<(u16, &'static str, &'static str)>) -> (Hub, Arc<Mutex<Vec<Asked>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        std::thread::spawn(move || {
            for (status, headers, body) in answers {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let (mut length, mut bearer) = (0usize, None);
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
                        break;
                    }
                    let lower = header.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    if lower.starts_with("authorization:") {
                        bearer = header.split_once(':').map(|(_, v)| v.trim().to_owned());
                    }
                }
                let mut sent = vec![0; length];
                let _ = reader.read_exact(&mut sent);
                seen.lock().expect("the list").push(Asked {
                    line: line.trim().to_owned(),
                    bearer,
                    body: String::from_utf8_lossy(&sent).into_owned(),
                });
                let mut stream = reader.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (Hub::at(&base), asked)
    }

    const ME: &str = r#"{"id":7,"email":"ada@example.com","name":"Ada Lovelace","picture":null,"tokens":"10.5"}"#;
    const ID: &str = r#"{"id_token":"google-identity","access_token":"g","expires_in":3599}"#;
    const SESSION: &str = r#"{"access_token":"meatika-token","token_type":"bearer"}"#;

    fn store() -> (Store, tempfile::TempDir) {
        let folder = tempfile::tempdir().expect("a folder");
        (
            Store::File(folder.path().join("deep").join("hub-sign-in")),
            folder,
        )
    }

    /// The browser coming back to the sign-in's port: each of `queries`
    /// as a request of its own, in order.
    fn browser(link: &str, queries: Vec<String>) {
        let query = link.split_once('?').expect("a query").1;
        let redirect = value(query, "redirect_uri").expect("a redirect");
        let port = redirect.rsplit(':').next().expect("a port").to_owned();
        std::thread::spawn(move || {
            for query in queries {
                let Ok(mut stream) = TcpStream::connect(format!("127.0.0.1:{port}")) else {
                    return;
                };
                let _ = write!(stream, "GET /{query} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
                let mut page = String::new();
                let _ = std::io::Read::read_to_string(&mut stream, &mut page);
            }
        });
    }

    /// The state in a sign-in page's link.
    fn state(link: &str) -> String {
        value(link.split_once('?').expect("a query").1, "state").expect("a state")
    }

    /// Runs a sign-in whose browser sends `back(state)` once the page is up;
    /// what it said last.
    fn signs_in(hub: Hub, store: Store, back: fn(&str) -> Vec<String>) -> Progress {
        let (send, said) = mpsc::channel();
        let running = sign_in(hub, store, move |progress| {
            if let Progress::Code(code) = &progress {
                browser(&code.link, back(&state(&code.link)));
            }
            let _ = send.send(progress);
        })
        .expect("started");
        let mut last = None;
        while let Ok(progress) = said.recv_timeout(Duration::from_secs(20)) {
            let done = !matches!(progress, Progress::Code(_));
            last = Some(progress);
            if done {
                break;
            }
        }
        drop(running);
        last.expect("the sign-in said something")
    }

    #[test]
    fn the_google_page_asks_for_this_client_with_pkce_and_comes_back_here() {
        let hub = Hub::at("http://127.0.0.1:1");
        let link = hub.google_link("http://127.0.0.1:4321", "the-challenge", "the-state");
        assert!(link.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        let query = link.split_once('?').unwrap().1;
        assert_eq!(value(query, "client_id").as_deref(), Some("client"));
        assert_eq!(
            value(query, "redirect_uri").as_deref(),
            Some("http://127.0.0.1:4321")
        );
        assert_eq!(
            value(query, "scope").as_deref(),
            Some("openid email profile")
        );
        assert_eq!(
            value(query, "code_challenge").as_deref(),
            Some("the-challenge")
        );
        assert_eq!(
            value(query, "code_challenge_method").as_deref(),
            Some("S256")
        );
        assert_eq!(value(query, "state").as_deref(), Some("the-state"));
        assert!(!link.contains(' '));
    }

    #[test]
    fn the_challenge_is_the_verifier_hashed_as_base64url() {
        // Computed apart, with Python's hashlib.
        assert_eq!(
            challenge("meatika-pkce-verifier"),
            "U516kIccVFAIAmzDV_pQYUgLMWyhsiB5Q94eSReFGgM"
        );
        let verifier = random(32).expect("random");
        assert_eq!(verifier.len(), 43);
        assert_ne!(verifier, random(32).expect("random"));
    }

    #[test]
    fn a_query_is_encoded_and_decoded_as_browsers_do() {
        assert_eq!(encode("a b/c~d"), "a%20b%2Fc~d");
        assert_eq!(decode("4%2F0AbC+d"), "4/0AbC d");
        assert_eq!(decode("100%"), "100%");
        // A broken escape is kept; a plus is still a space.
        assert_eq!(decode("%zz%+1"), "%zz% 1");
        assert_eq!(decode("caf%C3%A9"), "café");
        assert_eq!(value("a=1&code=x%2Fy&b", "code").as_deref(), Some("x/y"));
        assert_eq!(value("a=1&b", "b").as_deref(), Some(""));
        assert_eq!(value("a=1", "code"), None);
    }

    #[test]
    fn a_google_sign_in_runs_from_the_browser_to_the_person_and_is_kept() {
        let (hub, asked) = hub(vec![(200, "", ID), (200, "", SESSION), (200, "", ME)]);
        let (store, _folder) = store();
        let last = signs_in(hub, store.clone(), |state| {
            vec![
                // A browser asks for its icon too; that is not the answer.
                "favicon.ico".to_owned(),
                "?state=someone-else&code=stolen".to_owned(),
                format!("?state={}&code=4%2F0AbC&scope=email", encode(state)),
            ]
        });
        let Progress::SignedIn(person) = last else {
            panic!("signed in, not {last:?}");
        };
        assert_eq!(person.name, "Ada Lovelace");
        assert_eq!(person.username, "ada@example.com");
        assert_eq!(person.picture, None);
        assert_eq!(store.load().as_deref(), Some("meatika-token"));

        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 3);
        assert!(asked[0].line.starts_with("POST /google/token "));
        let exchanged = &asked[0].body;
        assert_eq!(value(exchanged, "code").as_deref(), Some("4/0AbC"));
        assert_eq!(
            value(exchanged, "grant_type").as_deref(),
            Some("authorization_code")
        );
        assert_eq!(value(exchanged, "client_secret").as_deref(), Some("secret"));
        assert_eq!(value(exchanged, "code_verifier").map(|v| v.len()), Some(43));
        assert!(
            value(exchanged, "redirect_uri")
                .unwrap()
                .starts_with("http://127.0.0.1:")
        );
        assert!(
            asked[1]
                .line
                .starts_with("POST /auth/google/desktop/login ")
        );
        assert_eq!(asked[1].body, r#"{"id_token":"google-identity"}"#);
        assert!(asked[2].line.starts_with("GET /auth/me "));
        assert_eq!(asked[2].bearer.as_deref(), Some("Bearer meatika-token"));
    }

    #[test]
    fn a_sign_in_turned_down_in_the_browser_ends_and_keeps_nothing() {
        let (hub, asked) = hub(vec![]);
        let (store, _folder) = store();
        let last = signs_in(hub, store.clone(), |state| {
            vec![format!("?state={}&error=access_denied", encode(state))]
        });
        assert!(matches!(last, Progress::Ended(Ending::Denied)), "{last:?}");
        assert_eq!(store.load(), None);
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_suspended_account_is_said_as_such() {
        let (hub, _asked) = hub(vec![
            (200, "", ID),
            (
                403,
                "",
                r#"{"detail":{"code":"ACCOUNT_SUSPENDED","message":"Suspended"}}"#,
            ),
        ]);
        let (store, _folder) = store();
        let last = signs_in(hub, store.clone(), |state| {
            vec![format!("?state={}&code=c", encode(state))]
        });
        assert!(
            matches!(last, Progress::Ended(Ending::Suspended)),
            "{last:?}"
        );
        assert_eq!(store.load(), None);
    }

    #[test]
    fn a_sign_in_closed_here_stops_waiting() {
        let (hub, _asked) = hub(vec![]);
        let (store, _folder) = store();
        let (send, said) = mpsc::channel();
        let running = sign_in(hub, store, move |progress| {
            let _ = send.send(progress);
        })
        .expect("started");
        let first = said.recv_timeout(Duration::from_secs(5)).expect("the page");
        assert!(matches!(first, Progress::Code(_)));
        running.cancel();
        let last = said.recv_timeout(Duration::from_secs(5)).expect("an end");
        assert!(
            matches!(last, Progress::Ended(Ending::Cancelled)),
            "{last:?}"
        );
    }

    #[test]
    fn a_password_sign_in_is_kept_and_a_refusal_carries_the_apis_words() {
        let (hub, asked) = hub(vec![
            (200, "", SESSION),
            (200, "", ME),
            (401, "", r#"{"detail":"Wrong email or password."}"#),
            (
                422,
                "",
                r#"{"detail":[{"loc":["body","email"],"msg":"bad"}]}"#,
            ),
        ]);
        let (store, _folder) = store();
        let person =
            sign_in_with_password(&hub, &store, " ada@example.com ", "pw").expect("signed in");
        assert_eq!(person.name, "Ada Lovelace");
        assert_eq!(token(&store).as_deref(), Some("meatika-token"));
        assert_eq!(
            hub.password("ada@example.com", "nope"),
            Err(Password::Refused {
                status: 401,
                message: Some("Wrong email or password.".to_owned())
            })
        );
        assert_eq!(
            hub.password("not an email", "pw"),
            Err(Password::Refused {
                status: 422,
                message: None
            })
        );
        let asked = asked.lock().unwrap();
        assert!(asked[0].line.starts_with("POST /auth/login "));
        assert_eq!(
            asked[0].body,
            r#"{"email":"ada@example.com","password":"pw"}"#
        );
    }

    #[test]
    fn a_sign_in_the_api_no_longer_takes_is_forgotten_and_one_it_cannot_be_asked_about_is_kept() {
        let (hub, _asked) = hub(vec![
            (500, "", "oops"),
            (401, "", "<html>a gateway</html>"),
            (401, "", r#"{"detail":"Could not validate credentials"}"#),
        ]);
        let (store, _folder) = store();
        store.save("old").expect("kept");
        assert!(signed_in(&hub, &store).is_err());
        assert_eq!(store.load().as_deref(), Some("old"));
        assert!(signed_in(&hub, &store).is_err());
        assert_eq!(store.load().as_deref(), Some("old"));
        assert_eq!(signed_in(&hub, &store), Ok(None));
        assert_eq!(store.load(), None);
    }

    #[test]
    fn signing_out_forgets_here_and_tells_the_api() {
        let (hub, asked) = hub(vec![(200, "", r#"{"ok":true}"#)]);
        let (store, _folder) = store();
        store.save("meatika-token").expect("kept");
        sign_out(&hub, &store);
        assert_eq!(store.load(), None);
        let asked = asked.lock().unwrap();
        assert!(asked[0].line.starts_with("POST /auth/logout "));
        assert_eq!(asked[0].bearer.as_deref(), Some("Bearer meatika-token"));
    }

    #[test]
    fn an_api_that_is_down_fails_the_call_and_keeps_the_sign_in() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        drop(listener);
        let hub = Hub::at(&base);
        let (store, _folder) = store();
        store.save("kept").expect("kept");
        assert!(signed_in(&hub, &store).is_err());
        assert_eq!(store.load().as_deref(), Some("kept"));
        assert!(matches!(
            hub.password("a@b.c", "pw"),
            Err(Password::Failed(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_kept_is_readable_by_this_account_alone() {
        use std::os::unix::fs::PermissionsExt;
        let (store, _folder) = store();
        store.save("first").expect("kept");
        store.save("second").expect("kept again");
        let Store::File(path) = &store else {
            panic!("a file store");
        };
        let mode = std::fs::metadata(path)
            .expect("the file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(store.load().as_deref(), Some("second"));
    }
}
