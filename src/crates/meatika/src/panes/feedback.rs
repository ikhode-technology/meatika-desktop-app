// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The feedback sheet: a note to Meatika's makers, sent to the website's
//! feedback box as its own form sends one, with the build and the system
//! it came from, so a report says where it happened.

use meatika_host::cloud::{Api, Failure};

use crate::host::on_ui;
use crate::i18n::t;
use crate::panes::Msg;
use crate::studio::Studio;
use crate::ui::{FeedbackPhase, FeedbackSheetData};

/// The most characters the website takes, the build's line included.
const LIMIT: usize = 5000;

/// What the feedback sheet is told.
#[derive(Debug)]
pub enum FeedbackMsg {
    /// Open the sheet.
    Open,
    /// Close it.
    Dismiss,
    /// Send what was written. Its text is never logged: see
    /// [`crate::panes`]' quiet list.
    Send(String),
    /// The website's answer.
    Sent(Result<(), String>),
    /// The community's place, for a conversation rather than a note.
    Community,
}

/// The sheet's state.
#[derive(Default)]
pub struct FeedbackPane {
    open: bool,
    phase: Phase,
    error: String,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    #[default]
    Writing,
    Sending,
    Sent,
}

/// The line added under a note: which Meatika, on what.
fn signature() -> String {
    format!(
        "\n\n-- Meatika desktop {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// The note as it is sent: trimmed, with the build's line, and cut to fit
/// the website's limit at a character, not inside one.
fn note(message: &str) -> String {
    let signature = signature();
    let room = LIMIT.saturating_sub(signature.chars().count());
    let body: String = message.trim().chars().take(room).collect();
    body + &signature
}

impl FeedbackPane {
    /// Handles one message.
    pub fn update(&mut self, msg: FeedbackMsg, studio: &mut Studio) {
        match msg {
            FeedbackMsg::Open => {
                if self.phase == Phase::Sent {
                    self.phase = Phase::Writing;
                }
                self.error.clear();
                self.open = true;
            }
            FeedbackMsg::Dismiss => {
                // A note on its way still goes; the sheet just closes.
                self.open = false;
                if self.phase == Phase::Sent {
                    self.phase = Phase::Writing;
                }
            }
            FeedbackMsg::Send(message) => {
                if self.phase != Phase::Writing || message.trim().is_empty() {
                    return;
                }
                self.phase = Phase::Sending;
                self.error.clear();
                let api = Api::new(&studio.host.dirs);
                let note = note(&message);
                let started = std::thread::Builder::new()
                    .name("meatika feedback".to_owned())
                    .spawn(move || {
                        let sent = api.feedback(&note).map_err(|failure| match failure {
                            Failure::Refused { status: 429, .. } => t("feedback.tooMany"),
                            Failure::Unreached(why) => {
                                log::info!("feedback: not sent: {why}");
                                t("account.unreachable")
                            }
                            other => {
                                log::info!("feedback: refused: {other}");
                                t("feedback.refused")
                            }
                        });
                        on_ui(move |studio, _, _| {
                            studio.handle(Msg::Feedback(FeedbackMsg::Sent(sent)));
                        });
                    });
                if let Err(why) = started {
                    log::warn!("feedback: could not start a thread to send: {why}");
                    self.phase = Phase::Writing;
                    self.error = t("feedback.refused");
                }
            }
            FeedbackMsg::Sent(Ok(())) => {
                log::info!("feedback: sent");
                self.phase = Phase::Sent;
                if !self.open {
                    studio.notify(&t("feedback.thanks"), false);
                    self.phase = Phase::Writing;
                }
            }
            FeedbackMsg::Sent(Err(why)) => {
                self.phase = Phase::Writing;
                if self.open {
                    self.error = why;
                } else {
                    studio.warn(&why);
                }
            }
            FeedbackMsg::Community => {
                if let Some(url) = crate::panes::start::link("discord")
                    && let Err(why) = crate::platform::open_link(&url)
                {
                    log::warn!("feedback: the browser would not open: {why}");
                }
            }
        }
    }

    /// What the sheet shows.
    pub fn data(&self) -> FeedbackSheetData {
        FeedbackSheetData {
            open: self.open,
            phase: match self.phase {
                Phase::Writing => FeedbackPhase::Writing,
                Phase::Sending => FeedbackPhase::Sending,
                Phase::Sent => FeedbackPhase::Sent,
            },
            error: self.error.clone().into(),
        }
    }

    /// Whether the sheet is up.
    pub fn is_open(&self) -> bool {
        self.open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_says_where_it_came_from_and_fits_the_website() {
        let sent = note("  It crashed when I split a clip.  ");
        assert!(sent.starts_with("It crashed when I split a clip.\n\n-- Meatika desktop "));
        assert!(sent.contains(std::env::consts::OS));
        let long = "ក".repeat(LIMIT * 2);
        let sent = note(&long);
        assert_eq!(sent.chars().count(), LIMIT);
        assert!(sent.ends_with(std::env::consts::ARCH));
    }
}
