// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where a tool's request goes: the window's server, or an API of this
//! process's own.
//!
//! [`Auto`] is both, and what an app that starts `meatika --mcp` gets: it
//! opens the window when a project is opened and there is none, so the
//! person sees their AI at work.
//!
//! Both take a [`Request`] and give back its result as JSON, so a tool
//! cannot tell them apart and the meaning of every request stays the
//! API's. A third backend - the window's own open project, once the
//! window can be asked to edit it ("live mode", #337) - is one more
//! implementation of [`Backend`], with nothing above it changing.
//!
//! - [`Window`]: a JSON-RPC connection to the server the Automation page
//!   runs. Found through the listing the window writes
//!   (`meatika_server::discovery`) or named by `MEATIKA_API_ADDRESS` and
//!   `MEATIKA_API_TOKEN`. Goes through the window's register of open
//!   projects, so the project on screen cannot be opened here and saved
//!   over, and through its one export slot.
//! - [`Headless`]: an [`Api`] in this process, writing under the user's
//!   home (or `MEATIKA_MCP_ROOTS`). Nothing to start first, and nothing
//!   shared with a window: a project open in the window can be opened here
//!   too, which is why the window's server is preferred when it is there.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use meatika_api::{Api, ApiError, AppDirs, ErrorCode, Request, Response, Stopper};
use meatika_server::client::Client;
use meatika_server::discovery;
use serde_json::Value;

/// How long a connection to the window's server may take to open.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long a window just started has to come up.
const STARTS: Duration = Duration::from_secs(30);

/// What a tool's request is handed to.
pub trait Backend: Send {
    /// Runs one request; its result as the JSON the API replies with.
    fn call(&mut self, request: Request) -> Result<Value, ApiError>;

    /// What this backend is, for the agent and the log: "window" or
    /// "headless", and where.
    fn describe(&self) -> Value;

    /// The session is over: stop what is running, and wait for it.
    fn finish(&mut self) {}
}

/// Which backend `meatika --mcp` uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    /// The window's server, the window opened for it if need be; this
    /// process where there can be no window, or it does not let apps in.
    #[default]
    Auto,
    /// The window's server, or an error saying how to turn it on.
    Window,
    /// This process, whatever else is running.
    Headless,
}

impl Mode {
    /// The mode a word names: "auto", "window" or "headless".
    pub fn parse(word: &str) -> Option<Mode> {
        match word.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Mode::Auto),
            "window" => Some(Mode::Window),
            "headless" => Some(Mode::Headless),
            _ => None,
        }
    }
}

/// The backend `mode` asks for, with the reason for whatever was not
/// chosen written to standard error, where an MCP client shows a server's
/// log.
pub fn open(mode: Mode) -> Result<Box<dyn Backend>, String> {
    match mode {
        Mode::Headless => Ok(Box::new(Headless::start()?)),
        Mode::Window => Ok(Box::new(Window::find()?)),
        Mode::Auto => Ok(Box::new(Auto::new())),
    }
}

/// Where the window's server is, and its token: the environment's if it
/// names them, the window's listing otherwise.
fn locate() -> Result<(SocketAddr, String), String> {
    let address = std::env::var("MEATIKA_API_ADDRESS")
        .ok()
        .filter(|text| !text.is_empty());
    let token = std::env::var("MEATIKA_API_TOKEN")
        .ok()
        .filter(|text| !text.is_empty());
    if let (Some(address), Some(token)) = (&address, &token) {
        let address = address.parse().map_err(|_| {
            format!("MEATIKA_API_ADDRESS {address:?} is not an address like 127.0.0.1:7420")
        })?;
        return Ok((address, token.clone()));
    }
    if address.is_some() != token.is_some() {
        return Err("MEATIKA_API_ADDRESS and MEATIKA_API_TOKEN go together".to_owned());
    }
    let dirs = AppDirs::locate()?;
    let path = discovery::path_in(&dirs.config);
    match discovery::read(&path)? {
        Some(listing) => Ok((listing.address, listing.token)),
        None => Err(
            "the Meatika window is not serving the API: open Meatika, then Settings > Automation, and turn on Scripts and apps"
                .to_owned(),
        ),
    }
}

/// The window's server, over a connection that is reopened once if it
/// drops - the window restarted its server, say.
pub struct Window {
    client: Client,
}

impl Window {
    /// Connects to the window's server.
    pub fn find() -> Result<Window, String> {
        let (address, token) = locate()?;
        let client = Client::connect(address, &token, PATIENCE)
            .map_err(|error| format!("{error} (if the window has closed, its listing is stale)"))?;
        Ok(Window { client })
    }

    /// Connects to the server at `address` with `token`.
    pub fn connect(address: SocketAddr, token: &str) -> Result<Window, String> {
        Ok(Window {
            client: Client::connect(address, token, PATIENCE)?,
        })
    }

    /// A project just opened or made, on the screen: an agent's work is to
    /// be seen. `otherwise` is the answer where it can't be shown.
    fn show(&mut self, path: String, otherwise: Result<Value, ApiError>) -> Result<Value, ApiError> {
        self.ask(Request::ProjectShow { path }).or(otherwise)
    }

    fn ask(&mut self, request: Request) -> Result<Value, ApiError> {
        match self.client.call(&request) {
            Err(error)
                if error
                    .message
                    .starts_with("the connection to the Meatika server") =>
            {
                let again = Window::find().map_err(|why| {
                    ApiError::failed(format!(
                        "{} - and reconnecting failed: {why}",
                        error.message
                    ))
                })?;
                *self = again;
                self.client.call(&request)
            }
            outcome => outcome,
        }
    }
}

impl Backend for Window {
    fn call(&mut self, request: Request) -> Result<Value, ApiError> {
        match &request {
            Request::ProjectOpen { path } => {
                let path = path.clone();
                let opened = self.ask(request)?;
                self.show(path, Ok(opened))
            }
            Request::ProjectCreate { .. } | Request::TemplateInstantiate { .. } => {
                let made = self.ask(request)?;
                // The newest of the recent projects is the one just made.
                let path = self.ask(Request::ProjectList).ok().and_then(|list| {
                    list.get(0)?.get("path")?.as_str().map(str::to_owned)
                });
                match path {
                    Some(path) => self.show(path, Ok(made)),
                    None => Ok(made),
                }
            }
            _ => self.ask(request),
        }
    }

    fn describe(&self) -> Value {
        serde_json::json!({ "mode": "window", "address": self.client.address().to_string() })
    }
}

/// The window where there is one or can be, this process otherwise.
#[derive(Default)]
pub struct Auto {
    window: Option<Window>,
    headless: Option<Headless>,
    /// The projects open in this process, to be handed to a window.
    open: BTreeSet<String>,
    /// A window was started and did not come up: not tried again.
    gave_up: bool,
}

impl Auto {
    /// Nothing is looked for until the first request.
    pub fn new() -> Auto {
        Auto::default()
    }

    /// The window, if it is up, with what was open here saved for it to
    /// open.
    fn window(&mut self) -> Option<&mut Window> {
        if self.window.is_none() && self.headless.as_mut().is_none_or(|own| own.api.running() == 0) {
            self.window = Window::find().ok();
            if self.window.is_some()
                && let Some(mut own) = self.headless.take()
            {
                for path in std::mem::take(&mut self.open) {
                    let _ = own.call(Request::ProjectClose { path, save: true });
                }
                own.finish();
            }
        }
        self.window.as_mut()
    }

    /// Starts the window and waits for its server, where the person has let
    /// apps in and there is a screen.
    fn start_window(&mut self) {
        if self.gave_up || self.headless.is_some() {
            return;
        }
        let Some(program) = window_program() else {
            return;
        };
        eprintln!("meatika mcp: opening the Meatika window");
        let started = std::process::Command::new(&program)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut window) = started else {
            self.gave_up = true;
            return;
        };
        let until = Instant::now() + STARTS;
        while Instant::now() < until && self.window().is_none() {
            // Gone already: no screen after all.
            if window.try_wait().is_ok_and(|ended| ended.is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        self.gave_up = self.window.is_none();
    }
}

/// The program whose window to open, where one may be: this is it, the
/// person turned on letting apps in, and there is a screen to open it on.
fn window_program() -> Option<PathBuf> {
    let program = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .filter(|path| path.file_stem().is_some_and(|name| name == "meatika"))
        })?;
    let screen = !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    let dirs = AppDirs::locate().ok()?;
    let settings = std::fs::read(dirs.config.join("settings.json")).ok()?;
    let settings: Value = serde_json::from_slice(&settings).ok()?;
    (screen && settings.pointer("/server/enabled") == Some(&Value::Bool(true))).then_some(program)
}

impl Backend for Auto {
    fn call(&mut self, request: Request) -> Result<Value, ApiError> {
        let begins = matches!(
            request,
            Request::ProjectOpen { .. } | Request::ProjectCreate { .. } | Request::TemplateInstantiate { .. }
        );
        if self.window().is_none() && begins {
            self.start_window();
        }
        if let Some(window) = self.window() {
            let outcome = window.call(request);
            if let Err(error) = &outcome
                && error.message.starts_with("the connection to the Meatika server")
            {
                // It was closed: the next project opened opens it again.
                self.window = None;
                return Err(ApiError::new(
                    ErrorCode::NotOpen,
                    "The Meatika window was closed. Call project_open to open it and the project again; what it saved is there.",
                ));
            }
            return outcome;
        }
        let own = match &mut self.headless {
            Some(own) => own,
            none => {
                eprintln!("meatika mcp: working without a window");
                none.insert(Headless::start().map_err(ApiError::failed)?)
            }
        };
        let path = match &request {
            Request::ProjectOpen { path } => Some(path.clone()),
            _ => None,
        };
        let outcome = own.call(request);
        if outcome.is_ok() && begins {
            let path = path.or_else(|| own.api.recents().first().map(|project| project.path.clone()));
            self.open.extend(path);
        }
        outcome
    }

    fn describe(&self) -> Value {
        match (&self.window, &self.headless) {
            (Some(window), _) => window.describe(),
            (None, Some(own)) => own.describe(),
            (None, None) => serde_json::json!({ "mode": "auto" }),
        }
    }

    fn finish(&mut self) {
        if let Some(own) = &mut self.headless {
            own.finish();
        }
    }
}

/// An API in this process.
pub struct Headless {
    api: Api,
    stopper: Stopper,
}

impl Headless {
    /// An API over this machine's app directories, writing under the
    /// roots `MEATIKA_MCP_ROOTS` names (the platform's path-list syntax),
    /// or the user's home.
    pub fn start() -> Result<Headless, String> {
        Ok(Headless::with_api(Api::new(Arc::new(|_| {}))?))
    }

    /// An API made by the caller - a test's, over a scratch folder.
    pub fn with_api(mut api: Api) -> Headless {
        let roots: Vec<PathBuf> = std::env::var_os("MEATIKA_MCP_ROOTS")
            .map(|roots| std::env::split_paths(&roots).collect())
            .filter(|roots: &Vec<PathBuf>| !roots.is_empty())
            .unwrap_or_else(meatika_server::home_root);
        api.add_capability("mcp");
        if api.roots().is_empty() {
            api.restrict_writes_to(roots);
        }
        let stopper = api.stopper();
        Headless { api, stopper }
    }
}

impl Backend for Headless {
    fn call(&mut self, request: Request) -> Result<Value, ApiError> {
        match self.api.dispatch(request) {
            Response::Result(reply) => serde_json::to_value(&reply)
                .map_err(|error| ApiError::failed(format!("the reply did not encode: {error}"))),
            Response::Error(error) => Err(error),
        }
    }

    fn describe(&self) -> Value {
        let roots: Vec<String> = self
            .api
            .roots()
            .iter()
            .map(|root| root.display().to_string())
            .collect();
        serde_json::json!({ "mode": "headless", "writesUnder": roots })
    }

    fn finish(&mut self) {
        self.stopper.cancel_all();
        self.api.finish();
    }
}
