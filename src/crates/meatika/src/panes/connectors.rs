// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The Connectors page: the person's own AI let in to edit over MCP - an
//! app on this computer by its setup file, Claude on the web by a link -
//! and the services files come from and videos go to.
//!
//! Nothing here is remembered as connected. An app is when its own setup
//! names this Meatika; a drive is there when its folder is; the link says
//! who asked for something through it, and when.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use meatika_core::halt::Halt;
use meatika_host::connect::{self, AiApp, Standing};
use meatika_host::tunnel::Tunnel;
use meatika_mcp::Http;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::settings::SettingsMsg;
use crate::studio::{Page, Studio};
use crate::ui::{AiAppData, AppStanding, LinkState};

/// How long after it last asked an AI is still said to be at work.
const AT_WORK: u64 = 90;

/// What the page asks for.
#[derive(Clone, Debug)]
pub enum ConnectorsMsg {
    /// An app's button: connected, brought up to date, or its site opened.
    App(i32),
    /// Meatika taken out of an app.
    Disconnect(i32),
    /// The link made.
    LinkOn,
    /// The link, or the making of it, ended.
    LinkOff,
    /// So much of the link's program has come.
    LinkProgress(f32),
    /// Files brought in from a drive, or its site opened.
    Drive(i32),
    /// A service's page, by name.
    Site(String),
    /// Look everything up again.
    Look,
}

/// The link: an address on the internet, and the server behind it.
struct Link {
    /// Before the server: no request comes in to one that has gone.
    tunnel: Tunnel,
    http: Http,
}

/// The page's state.
#[derive(Default)]
pub struct ConnectorsPane {
    /// When the page was last looked up, and for which project.
    seen: std::cell::RefCell<Option<(Instant, String)>>,
    link: Option<Link>,
    /// Set to stop the link being made; there while it is.
    making: Option<Arc<AtomicBool>>,
    progress: f32,
    error: String,
}

/// The mark an app goes by; see ui/brand-mark.slint.
fn mark(app: AiApp) -> &'static str {
    match app {
        AiApp::ClaudeDesktop | AiApp::ClaudeCode => "claude",
        AiApp::Codex => "codex",
        AiApp::Cursor => "cursor",
        AiApp::Gemini => "gemini",
        AiApp::VsCode => "vscode",
        AiApp::Windsurf => "windsurf",
    }
}

/// The page a service is used on, by the name of its mark.
fn site(name: &str) -> Option<&'static str> {
    Some(match name {
        "claude" => "https://claude.ai/settings/connectors",
        "youtube" => "https://www.youtube.com/upload",
        "tiktok" => "https://www.tiktok.com/upload",
        "facebook" => "https://www.facebook.com/reels/create",
        "instagram" => "https://www.instagram.com/",
        _ => return None,
    })
}

/// Google Drive, Dropbox and OneDrive, as the page lists them.
const DRIVE_SITES: [&str; 3] = [
    "https://www.google.com/drive/download/",
    "https://www.dropbox.com/install",
    "https://www.microsoft.com/microsoft-365/onedrive/download",
];

/// The folder each drive's own app keeps on this computer, where it is
/// there.
fn drive_folder(index: usize, home: &std::path::Path) -> Option<PathBuf> {
    let under = |names: &[&str]| -> Vec<PathBuf> { names.iter().map(|name| home.join(name)).collect() };
    let mut places = match index {
        0 => {
            let mut places = under(&["Google Drive", "GoogleDrive", "My Drive"]);
            if cfg!(windows) {
                places.extend(('G'..='I').map(|letter| PathBuf::from(format!("{letter}:\\My Drive"))));
            }
            places
        }
        1 => under(&["Dropbox"]),
        2 => {
            let mut places: Vec<PathBuf> =
                std::env::var_os("OneDrive").map(PathBuf::from).into_iter().collect();
            places.extend(under(&["OneDrive"]));
            places
        }
        _ => return None,
    };
    // A Mac keeps them all in one folder, each with its account's name.
    let prefix = ["GoogleDrive", "Dropbox", "OneDrive"][index];
    if cfg!(target_os = "macos")
        && let Ok(entries) = std::fs::read_dir(home.join("Library").join("CloudStorage"))
    {
        places.extend(
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
                .map(|entry| entry.path()),
        );
    }
    places.into_iter().find(|place| place.is_dir())
}

/// A page opened in the browser, or why not.
fn open(studio: &mut Studio, address: &str) {
    if let Err(error) = crate::platform::open_link(address) {
        studio.notify(&error, true);
    }
}

impl ConnectorsPane {
    /// Applies one message.
    pub fn update(&mut self, msg: ConnectorsMsg, studio: &mut Studio) {
        match msg {
            ConnectorsMsg::App(index) => {
                let Some(app) = usize::try_from(index).ok().and_then(|i| AiApp::ALL.get(i)) else {
                    return;
                };
                let (Some((home, config)), Some(program)) = (connect::places(), connect::program())
                else {
                    studio.notify(&t("connectAi.noHome"), true);
                    return;
                };
                if connect::standing(*app, &home, &config, &program) == Standing::Missing {
                    open(studio, app.site());
                    return;
                }
                match connect::connect(*app, &home, &config, &program) {
                    Ok(file) => {
                        log::info!("connectors: Meatika added to {} in {}", app.name(), file.display());
                        studio.notify(&tf("connectAi.done", &[&app.name()]), false);
                        studio.handle(Msg::Settings(SettingsMsg::LetAiIn));
                    }
                    Err(why) => {
                        log::warn!("connectors: could not add Meatika to {}: {why}", app.name());
                        studio.notify(&why, true);
                    }
                }
                self.look_again();
            }
            ConnectorsMsg::Disconnect(index) => {
                let Some(app) = usize::try_from(index).ok().and_then(|i| AiApp::ALL.get(i)) else {
                    return;
                };
                let Some((home, config)) = connect::places() else {
                    return;
                };
                match connect::disconnect(*app, &home, &config) {
                    Ok(()) => {
                        log::info!("connectors: Meatika taken out of {}", app.name());
                        studio.notify(&tf("connectors.disconnected", &[&app.name()]), false);
                    }
                    Err(why) => studio.notify(&why, true),
                }
                self.look_again();
            }
            ConnectorsMsg::LinkOn => self.make_link(studio),
            ConnectorsMsg::LinkOff => {
                log::info!("connectors: the link is off");
                if let Some(making) = self.making.take() {
                    making.store(true, Ordering::Relaxed);
                }
                self.error.clear();
                // Ending the tunnel waits for its program to go: not on
                // the window's thread.
                if let Some(link) = self.link.take() {
                    std::thread::spawn(move || drop(link));
                }
            }
            ConnectorsMsg::LinkProgress(progress) => self.progress = progress,
            ConnectorsMsg::Drive(index) => {
                let Some(at) = usize::try_from(index).ok().filter(|at| *at < DRIVE_SITES.len()) else {
                    return;
                };
                match connect::places().and_then(|(home, _)| drive_folder(at, &home)) {
                    Some(folder) => crate::host::pick_files_in(
                        t("lib.importMedia"),
                        folder,
                        |studio, _, _, paths| studio.bring_in(paths),
                    ),
                    None => open(studio, DRIVE_SITES[at]),
                }
            }
            ConnectorsMsg::Site(name) => {
                if let Some(address) = site(&name) {
                    open(studio, address);
                }
            }
            ConnectorsMsg::Look => {
                self.look_again();
                if let Some(link) = &mut self.link
                    && !link.tunnel.is_open()
                {
                    log::warn!("connectors: the link's tunnel ended by itself");
                    self.link = None;
                    self.error = t("link.lost");
                }
            }
        }
    }

    /// Starts the server on this computer and, off the window's thread, the
    /// tunnel to it.
    fn make_link(&mut self, studio: &mut Studio) {
        if self.link.is_some() || self.making.is_some() {
            return;
        }
        self.error.clear();
        self.progress = 0.0;
        studio.handle(Msg::Settings(SettingsMsg::LetAiIn));
        let http = match meatika_server::mint_token().and_then(|secret| Http::start(&secret)) {
            Ok(http) => http,
            Err(why) => {
                self.error = why;
                return;
            }
        };
        log::info!("connectors: making the link");
        let cancel = Arc::new(AtomicBool::new(false));
        self.making = Some(Arc::clone(&cancel));
        let data = studio.host.dirs.data.clone();
        std::thread::spawn(move || {
            let mut told = 0.0_f32;
            let made = Tunnel::open(&data, http.port(), &cancel, &mut |progress| {
                if progress - told >= 0.01 || progress >= 1.0 {
                    told = progress;
                    crate::host::on_ui(move |studio, _, _| {
                        studio.handle(Msg::Connectors(ConnectorsMsg::LinkProgress(progress)));
                    });
                }
            });
            crate::host::on_ui(move |studio, _, _| {
                studio.connectors.landed(&cancel, http, made);
            });
        });
    }

    /// The tunnel is open, or is not to be.
    fn landed(&mut self, cancel: &Arc<AtomicBool>, http: Http, made: Result<Tunnel, Halt>) {
        // Turned off since, or turned off and on again.
        if !self.making.as_ref().is_some_and(|making| Arc::ptr_eq(making, cancel)) {
            return;
        }
        self.making = None;
        match made {
            Ok(tunnel) => {
                // Never the address itself: it lets its reader in.
                log::info!("connectors: the link is on");
                self.link = Some(Link { tunnel, http });
            }
            Err(Halt::Cancelled) => {}
            Err(Halt::Failed(why)) => {
                log::warn!("connectors: no link: {why}");
                self.error = why;
            }
        }
    }

    /// The link ended, for the window that is closing.
    pub fn close(&mut self) {
        if let Some(making) = self.making.take() {
            making.store(true, Ordering::Relaxed);
        }
        self.link = None;
    }

    /// Everything is to be looked up again at the next publish.
    fn look_again(&self) {
        *self.seen.borrow_mut() = None;
    }

    /// Who is using the link, in words, and whether someone is now.
    fn status(&self) -> (String, bool) {
        let Some(seen) = self.link.as_ref().and_then(|link| link.http.seen()) else {
            return (t("link.waiting"), false);
        };
        let name = if seen.client.is_empty() { t("link.anAi") } else { seen.client };
        let ago = seen.at.elapsed().as_secs();
        if ago < AT_WORK {
            (tf("link.inUse", &[&name]), true)
        } else {
            (tf("link.lastUsed", &[&name, &(ago / 60).max(1)]), false)
        }
    }

    /// The page, while it is up.
    pub fn publish(&self, app: &crate::ui::App, studio: &Studio) {
        if studio.page != Page::Connectors {
            return;
        }
        let page = app.global::<crate::ui::Connectors>();
        page.set_link(match (&self.link, &self.making) {
            (Some(_), _) => LinkState::On,
            (None, Some(_)) => LinkState::Starting,
            (None, None) => LinkState::Off,
        });
        page.set_link_progress(self.progress);
        page.set_link_error(self.error.as_str().into());
        if let Some(Link { tunnel, http }) = &self.link {
            page.set_link_address(format!("{}{}", tunnel.address(), http.path()).into());
            page.set_link_local(format!("http://127.0.0.1:{}{}", http.port(), http.path()).into());
            let (status, used) = self.status();
            page.set_link_status(status.into());
            page.set_link_used(used);
        }
        let path = studio
            .session
            .as_ref()
            .map(|session| session.path().to_owned())
            // With none open, the one last worked on.
            .or_else(|| studio.last_project())
            .unwrap_or_default();
        // The apps' setup files are read at most every two seconds: this
        // runs with every publish.
        let mut seen = self.seen.borrow_mut();
        let fresh = seen
            .as_ref()
            .is_some_and(|(at, held)| at.elapsed().as_secs() < 2 && *held == path);
        if fresh {
            return;
        }
        *seen = Some((Instant::now(), path.clone()));
        let places = connect::places();
        let program = connect::program();
        let apps: Vec<AiAppData> = AiApp::ALL
            .iter()
            .map(|app| {
                let standing = match (&places, &program) {
                    (Some((home, config)), Some(program)) => {
                        connect::standing(*app, home, config, program)
                    }
                    _ => Standing::Missing,
                };
                AiAppData {
                    name: app.name().into(),
                    mark: mark(*app).into(),
                    standing: match standing {
                        Standing::Missing => AppStanding::Missing,
                        Standing::Ready => AppStanding::Ready,
                        Standing::Stale => AppStanding::Stale,
                        Standing::Connected => AppStanding::Connected,
                    },
                }
            })
            .collect();
        // Only when they changed: new rows would take a press with them.
        if slint::Model::iter(&page.get_apps()).ne(apps.iter().cloned()) {
            page.set_apps(ModelRc::new(VecModel::from(apps)));
        }
        let drives: Vec<bool> = (0..DRIVE_SITES.len())
            .map(|index| {
                places
                    .as_ref()
                    .is_some_and(|(home, _)| drive_folder(index, home).is_some())
            })
            .collect();
        if slint::Model::iter(&page.get_drives()).ne(drives.iter().copied()) {
            page.set_drives(ModelRc::new(VecModel::from(drives)));
        }
        page.set_setup(SharedString::from(
            program.as_deref().map(connect::snippet).unwrap_or_default(),
        ));
        page.set_prompt(
            match (&program, path.is_empty()) {
                (Some(program), false) => connect::prompt(program, &path),
                _ => String::new(),
            }
            .into(),
        );
        page.set_project_path(path.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_is_there_when_its_folder_is() {
        let home = std::env::temp_dir().join(format!("meatika-drives-{}", std::process::id()));
        std::fs::create_dir_all(home.join("Dropbox")).expect("a folder");
        assert_eq!(drive_folder(1, &home), Some(home.join("Dropbox")));
        if std::env::var_os("OneDrive").is_none() {
            assert_eq!(drive_folder(2, &home), None);
        }
        assert_eq!(drive_folder(9, &home), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn every_service_on_the_page_leads_somewhere() {
        for name in ["claude", "youtube", "tiktok", "facebook", "instagram"] {
            assert!(site(name).is_some_and(|address| address.starts_with("https://")), "{name}");
        }
        assert_eq!(site("nowhere"), None);
    }
}
