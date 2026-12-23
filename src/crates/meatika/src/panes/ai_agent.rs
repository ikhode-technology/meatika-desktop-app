// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The AI agent page: the person's own AI app - Claude, ChatGPT, Gemini and
//! the rest - connected to Meatika over MCP, and what to paste into it so
//! it starts on a project. The app edits; Meatika has no chat of its own.

use slint::ComponentHandle;

use crate::studio::Studio;

/// The page's state.
#[derive(Default)]
pub struct AiAgentPane {
    /// When the AI apps' setup files were last read, and for which project.
    seen: std::cell::RefCell<Option<(std::time::Instant, String)>>,
}

impl AiAgentPane {
    /// The page for the person's own AI app: which apps Meatika is in,
    /// and what to copy for one it does not know.
    pub fn publish(&self, app: &crate::ui::App, studio: &Studio) {
        use meatika_host::connect;
        let page = app.global::<crate::ui::AiAgent>();
        page.set_project_open(studio.session.is_some());
        let path = studio
            .session
            .as_ref()
            .map(|session| session.path().to_owned())
            // With none open, the one last worked on.
            .or_else(|| {
                studio
                    .recents
                    .iter()
                    .find(|recent| recent.present)
                    .map(|recent| recent.info.path.clone())
            })
            .unwrap_or_default();
        // The apps' setup files are read at most every two seconds: this
        // runs with every publish, playback's included.
        let mut seen = self.seen.borrow_mut();
        let fresh = seen
            .as_ref()
            .is_some_and(|(at, held)| at.elapsed().as_secs() < 2 && *held == path);
        if fresh {
            return;
        }
        *seen = Some((std::time::Instant::now(), path.clone()));
        let places = connect::places();
        let program = connect::program();
        page.set_apps(slint::ModelRc::new(slint::VecModel::from(
            connect::AiApp::ALL
                .iter()
                .map(|app| slint::SharedString::from(app.name()))
                .collect::<Vec<_>>(),
        )));
        page.set_apps_connected(slint::ModelRc::new(slint::VecModel::from(
            connect::AiApp::ALL
                .iter()
                .map(|app| {
                    places
                        .as_ref()
                        .is_some_and(|(home, config)| connect::is_connected(*app, home, config))
                })
                .collect::<Vec<_>>(),
        )));
        page.set_setup(
            program
                .as_deref()
                .map(connect::snippet)
                .unwrap_or_default()
                .into(),
        );
        page.set_prompt(
            match (&program, path.is_empty()) {
                (Some(program), false) => connect::prompt(program, &path),
                _ => String::new(),
            }
            .into(),
        );
        page.set_project_path(path.into());
    }

    /// The apps' setup is to be read again at the next publish: one was
    /// just connected.
    pub fn look_again(&self) {
        *self.seen.borrow_mut() = None;
    }
}
