// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The account: who is signed in to the Meatika account, the sheet that
//! signs someone in, and the menu under the title strip's account button.
//!
//! Signing in is never asked for and never needed to edit: nothing on this
//! computer waits on it. The host does the work (`meatika_host::account`);
//! this shows it.
//!
//! The API is somebody else's computer, and the editor does not lean on
//! it. Every call to it runs on a thread of this module's own - not on the
//! engine's lanes, where an API that hangs would hold a place a waveform or
//! a download wants - and comes back as a message. An API that is down,
//! slow or talking nonsense leaves the button as it was and, at most, a
//! sentence in the sheet the person opened themselves.

use meatika_host::account::{self, Ending, Hub, Password, Person, Progress, SignIn, Store};

use crate::host::on_ui;
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::connectors::ConnectorsMsg;
use crate::studio::Studio;
use crate::ui::{AccountPhase, AccountSheetData, AvatarData};

#[derive(Debug)]
pub enum AccountMsg {
    /// The launch: ask the API who the kept sign-in is for.
    Recall,
    /// The account menu opened: who is signed in asked again, quietly,
    /// for the balance the cloud's work has spent since.
    Balance,
    /// The API's answer to [`AccountMsg::Recall`].
    Recalled(Result<Option<Person>, String>),
    /// The account button, with nobody signed in: the sheet, on its choice.
    SignIn,
    /// The sheet's Continue with Google.
    Google,
    /// The sheet's Sign in, with what was typed. The password goes to the
    /// API and is kept nowhere.
    Password { email: String, password: Secret },
    /// The API's answer to a password, and which try it answers.
    Checked(u32, Result<Person, Password>),
    /// The sheet's × or Cancel.
    Dismiss,
    /// The sheet's Open the browser.
    OpenBrowser,
    /// The sheet's Try again: back to the choice.
    Retry,
    /// A page of the website: `signup`, `forgot-password`.
    Site(String),
    /// How a Google sign-in is going, and which one: see
    /// [`AccountPane::attempt`].
    Progress(u32, Progress),
    /// The menu's Open meatika.dev.
    OpenProfile,
    /// The menu's Sign out.
    SignOut,
}

/// A password on its way to the API: never printed, in a log or anywhere.
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("[hidden]")
    }
}

/// Who is signed in, and the sign-in under way if there is one.
#[derive(Default)]
pub struct AccountPane {
    open: bool,
    phase: Phase,
    /// Google's page, to open again.
    link: String,
    /// The email last typed.
    email: String,
    /// Why the last password did not sign in, under the form.
    error: String,
    message: String,
    person: Option<Person>,
    running: Option<SignIn>,
    /// Counts sign-ins begun. A sign-in closed here goes on for as long as
    /// its last question to the API takes, and what it says after that is
    /// about a sheet that has moved on, perhaps to another sign-in: only
    /// the newest one's word is taken.
    attempt: u32,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Choose,
    Asking,
    Waiting,
    Checking,
    Failed,
}

impl AccountPane {
    pub fn update(&mut self, msg: AccountMsg, studio: &mut Studio) {
        match msg {
            AccountMsg::Recall | AccountMsg::Balance => {
                // The name kept from the last launch stands until the API
                // answers, so the button does not blink signed out first -
                // and with no network it is all there is to show. Asked
                // again for the balance, what is up stays up.
                if matches!(msg, AccountMsg::Recall) {
                    self.person = studio.prefs.hub_person();
                    studio.handle(Msg::Connectors(ConnectorsMsg::LinkTend));
                } else if self.person.is_none() {
                    return;
                }
                let store = Store::system(&studio.host.dirs);
                apart("recall", move || {
                    let result = account::signed_in(&Hub::new(), &store);
                    on_ui(move |studio, _, _| {
                        studio.handle(Msg::Account(AccountMsg::Recalled(result)));
                    });
                });
            }
            AccountMsg::Recalled(Ok(person)) => self.settle(person, studio),
            // No answer says nothing about the sign-in: it is kept, and
            // the name kept with it stays up.
            AccountMsg::Recalled(Err(why)) => {
                log::info!("account: the API was not asked who is signed in: {why}");
            }
            AccountMsg::SignIn | AccountMsg::Retry => self.choose(),
            AccountMsg::Google => self.google(studio),
            AccountMsg::Password { email, password } => {
                self.password(email, password, studio);
            }
            AccountMsg::Checked(attempt, _) if attempt != self.attempt => {}
            AccountMsg::Checked(_, Ok(person)) => self.signed_in_as(person, studio),
            AccountMsg::Checked(_, Err(Password::Refused { status, message })) => {
                self.phase = Phase::Choose;
                self.error = message.unwrap_or_else(|| match status {
                    401 | 403 => t("account.wrongPassword"),
                    429 => t("account.tooMany"),
                    _ => t("account.checkEntry"),
                });
            }
            AccountMsg::Checked(_, Err(Password::Failed(why))) => {
                log::warn!("account: the password sign-in failed: {why}");
                self.phase = Phase::Failed;
                self.message = t("account.unreachable");
            }
            AccountMsg::Dismiss => {
                self.running = None;
                self.attempt = self.attempt.wrapping_add(1);
                self.open = false;
            }
            AccountMsg::OpenBrowser => {
                if !self.link.is_empty() {
                    open(&self.link, studio);
                }
            }
            AccountMsg::Site(page) => {
                let page = match page.as_str() {
                    "signup" | "forgot-password" | "projects" => page,
                    _ => return,
                };
                open(&Hub::new().page(&page), studio);
            }
            // A sign-in that was closed and is only now hearing of it.
            AccountMsg::Progress(attempt, progress) if attempt != self.attempt => {
                // Signed in in the instant it was closed here: nobody asked
                // for it any more, so it is handed back.
                if matches!(progress, Progress::SignedIn(_))
                    && self.running.is_none()
                    && self.person.is_none()
                {
                    let store = Store::system(&studio.host.dirs);
                    apart("sign-out", move || account::sign_out(&Hub::new(), &store));
                }
            }
            AccountMsg::Progress(_, Progress::Code(code)) => {
                self.phase = Phase::Waiting;
                self.link = code.link;
                open(&self.link, studio);
            }
            AccountMsg::Progress(_, Progress::SignedIn(person)) => {
                self.running = None;
                self.signed_in_as(person, studio);
            }
            AccountMsg::Progress(_, Progress::Ended(ending)) => {
                self.running = None;
                self.phase = Phase::Failed;
                self.message = match ending {
                    // Closed here, which takes the sheet down and moves the
                    // count on: this one's end is not heard under its number.
                    Ending::Cancelled => return,
                    Ending::Denied => t("account.declined"),
                    Ending::Expired => t("account.timedOut"),
                    Ending::Suspended => t("account.suspended"),
                    // Why is in the log, where the host wrote it: an address
                    // and a socket's error are no use to the person reading
                    // the sheet.
                    Ending::Failed(_) => t("account.unreachable"),
                };
            }
            AccountMsg::OpenProfile => {
                if let Some(person) = &self.person {
                    open(&person.profile, studio);
                }
            }
            AccountMsg::SignOut => {
                self.settle(None, studio);
                studio.notify(&t("account.signedOut"), false);
                let store = Store::system(&studio.host.dirs);
                apart("sign-out", move || account::sign_out(&Hub::new(), &store));
            }
        }
    }

    /// Puts the sheet up on its choice, with any sign-in before it
    /// dropped.
    fn choose(&mut self) {
        self.running = None;
        self.attempt = self.attempt.wrapping_add(1);
        self.open = true;
        self.phase = Phase::Choose;
        self.link.clear();
        self.error.clear();
        self.message.clear();
    }

    /// Starts a Google sign-in: the browser opens when the port is up.
    fn google(&mut self, studio: &mut Studio) {
        if self.phase != Phase::Choose {
            return;
        }
        self.phase = Phase::Asking;
        self.attempt = self.attempt.wrapping_add(1);
        let attempt = self.attempt;
        let store = Store::system(&studio.host.dirs);
        let started = account::sign_in(Hub::new(), store, move |progress| {
            on_ui(move |studio, _, _| {
                studio.handle(Msg::Account(AccountMsg::Progress(attempt, progress)));
            });
        });
        match started {
            Ok(running) => self.running = Some(running),
            Err(why) => {
                self.phase = Phase::Failed;
                log::warn!("account: the sign-in could not start: {why}");
                self.message = t("account.unreachable");
            }
        }
    }

    /// Sends an email and a password to the API, on a thread of its own.
    fn password(&mut self, email: String, password: Secret, studio: &mut Studio) {
        if self.phase != Phase::Choose {
            return;
        }
        let email = email.trim().to_owned();
        self.email = email.clone();
        self.error.clear();
        if !email.contains('@') {
            self.error = t("account.checkEntry");
            return;
        }
        self.phase = Phase::Checking;
        self.attempt = self.attempt.wrapping_add(1);
        let attempt = self.attempt;
        let store = Store::system(&studio.host.dirs);
        apart("password", move || {
            let result = account::sign_in_with_password(&Hub::new(), &store, &email, &password.0);
            on_ui(move |studio, _, _| {
                studio.handle(Msg::Account(AccountMsg::Checked(attempt, result)));
            });
        });
    }

    fn signed_in_as(&mut self, person: Person, studio: &mut Studio) {
        self.open = false;
        self.error.clear();
        let who = if person.name.trim().is_empty() {
            person.username.clone()
        } else {
            person.name.clone()
        };
        studio.notify(&tf("account.signedInAs", &[&who]), false);
        self.settle(Some(person), studio);
    }

    /// Who is signed in from here on, kept for the next launch's button,
    /// and the account's voices heard again for them, or let go.
    fn settle(&mut self, person: Option<Person>, studio: &mut Studio) {
        if studio.prefs.set_hub_person(person.as_ref()) {
            studio.prefs.save(&studio.host.dirs);
        }
        self.person = person;
        cloud_voices(studio);
        studio.handle(Msg::Connectors(ConnectorsMsg::LinkTend));
    }

    /// The name of who is signed in; empty for nobody.
    pub fn name(&self) -> &str {
        self.person.as_ref().map_or("", |person| person.name.as_str())
    }

    pub fn signed_in(&self) -> bool {
        self.person.is_some()
    }

    /// The signed-in person's name and email, for the menu.
    /// The account's tokens, when the API said.
    pub fn tokens(&self) -> Option<&str> {
        self.person.as_ref()?.tokens.as_deref()
    }

    pub fn names(&self) -> Option<(&str, &str)> {
        self.person
            .as_ref()
            .map(|person| (person.name.as_str(), person.username.as_str()))
    }

    /// The account button's face.
    pub fn avatar(&self) -> AvatarData {
        let name = self.person.as_ref().map_or("", |person| {
            if person.name.trim().is_empty() {
                person.username.as_str()
            } else {
                person.name.as_str()
            }
        });
        AvatarData {
            letter: crate::panes::speech::avatar_letter(name).into(),
            hue: crate::panes::speech::avatar_hue(name),
            ..Default::default()
        }
    }

    pub fn data(&self) -> AccountSheetData {
        AccountSheetData {
            open: self.open,
            phase: match self.phase {
                Phase::Choose => AccountPhase::Choose,
                Phase::Asking => AccountPhase::Asking,
                Phase::Waiting => AccountPhase::Waiting,
                Phase::Checking => AccountPhase::Checking,
                Phase::Failed => AccountPhase::Failed,
            },
            email: self.email.as_str().into(),
            error: self.error.as_str().into(),
            message: self.message.as_str().into(),
        }
    }
}

/// Asks the API for the account's voices, on a thread of its own, and has
/// the settings read their lists again when it answers: signed out, the
/// voices are let go. A failure leaves the voices last heard.
pub fn cloud_voices(studio: &Studio) {
    let dirs = studio.host.dirs.clone();
    apart("voices", move || {
        if let Err(why) = meatika_speech::cloud::refresh(&dirs) {
            log::info!("account: the account's voices were not heard: {why}");
        }
        on_ui(move |studio, _, _| {
            studio.handle(Msg::Settings(crate::panes::settings::SettingsMsg::Rescan));
        });
    });
}

/// Runs `work` on a thread of its own, for a question to the API. A thread
/// that will not start costs the question and nothing else.
fn apart(what: &str, work: impl FnOnce() + Send + 'static) {
    let started = std::thread::Builder::new()
        .name(format!("meatika account {what}"))
        .spawn(work);
    if let Err(why) = started {
        log::warn!("account: could not start a thread to {what}: {why}");
    }
}

/// Opens `url` in the browser; an opener that will not is said, since the
/// sheet is then waiting on a page nobody is looking at.
fn open(url: &str, studio: &mut Studio) {
    if let Err(why) = crate::platform::open_link(url) {
        log::warn!("account: the browser would not open: {why}");
        studio.warn(&t("account.browserClosed"));
    }
}
