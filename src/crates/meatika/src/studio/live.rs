// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Live mode: an agent - the chat beside the timeline, or an app such as
//! Claude Desktop through `meatika --mcp` - editing the project on screen.
//!
//! A request on the window's project is run here, on the window's thread,
//! by an API of the window's own that the session is lent to for the one
//! request: the API's meaning of every method, and the window's undo, its
//! drawing and its autosave after. Everything else an agent asks runs
//! where it was asked, off this thread.

use std::sync::Arc;
use std::time::Duration;

use meatika_api::{ApiError, ErrorCode, Request, Response};

use meatika_doc::model::Model;

use super::Studio;
use crate::doc_view;

/// How long an agent's request waits for the window before it gives up:
/// a modal dialog or a long import can hold the window's thread.
const PATIENCE: Duration = Duration::from_secs(120);

/// How far into a clip the playhead goes to show it, in seconds.
const SETTLED: f64 = 0.6;

impl Studio {
    /// Runs `request` on the project on screen, putting it there first when
    /// that is what is asked.
    pub fn live_dispatch(&mut self, request: Request) -> Response {
        let request = match request {
            Request::ProjectShow { path } => match self.show_project(&path) {
                Ok(path) => Request::ProjectGet { path },
                Err(why) => return Response::Error(ApiError::new(ErrorCode::Refused, why)),
            },
            request => request,
        };
        let Some(session) = self.session.take() else {
            return Response::Error(ApiError::new(
                ErrorCode::NotOpen,
                "the window has no project open",
            ));
        };
        self.flush_commit();
        let path = session.path().to_owned();
        let before = session.document();
        let dirs = self.host.dirs.clone();
        let api = self
            .live_api
            .get_or_insert_with(|| meatika_api::Api::with_dirs(dirs, Arc::new(|_| {})));
        api.lend(&path, session);
        let response = api.dispatch(request);
        self.session = api.take_back(&path);
        let changed = self
            .session
            .as_ref()
            .is_some_and(|session| !meatika_doc::Document::ptr_eq(&before, &session.document()));
        if changed {
            self.echo = None;
            self.refresh_document();
            self.after_change();
            if !self.playing
                && let Some(at) = worth_seeing(&before, self.doc(), f64::from(self.playhead))
            {
                self.seek(at as f32);
            }
        }
        response
    }

    /// The project in the folder `path` up in the editor, opened if it is
    /// not the one open; the path it goes by.
    fn show_project(&mut self, path: &str) -> Result<String, String> {
        let same = |open: &str| {
            open == path
                || std::fs::canonicalize(open)
                    .ok()
                    .zip(std::fs::canonicalize(path).ok())
                    .is_some_and(|(open, path)| open == path)
        };
        if !self.session.as_ref().is_some_and(|session| same(session.path())) {
            self.open_project_at(path)?;
        }
        self.page = super::Page::Editor;
        self.session
            .as_ref()
            .map(|session| session.path().to_owned())
            .ok_or_else(|| "The project could not be opened".to_owned())
    }
}

/// Where the playhead should go for the person to see what an agent changed
/// between `before` and `after`: into the first item that is new or
/// different. Nowhere when one of those is under it already, or when things
/// were only taken away.
fn worth_seeing(before: &Model, after: &Model, playhead: f64) -> Option<f64> {
    let old: std::collections::HashMap<_, _> = doc_view::items(before).into_iter().collect();
    let mut first: Option<(f64, f64)> = None;
    for (id, item) in doc_view::items(after) {
        if old.get(&id).is_some_and(|was| *was == item) {
            continue;
        }
        let (start, end) = (doc_view::start_s(item), doc_view::end_s(item));
        if (start..end).contains(&playhead) {
            return None;
        }
        if first.is_none_or(|(at, _)| start < at) {
            first = Some((start, end));
        }
    }
    // A little way in: what comes in by an animation is there by then.
    first.map(|(start, end)| start + ((end - start) / 2.0).min(SETTLED))
}

/// What the window's server and the chat hand requests on the project on
/// screen to: each is run on the window's thread and its answer waited for.
pub fn forwarder() -> meatika_api::Live {
    Arc::new(|request: Request| {
        let (send, receive) = std::sync::mpsc::channel();
        crate::host::on_ui(move |studio, _, _| {
            let _ = send.send(studio.live_dispatch(request));
        });
        receive.recv_timeout(PATIENCE).unwrap_or_else(|_| {
            Response::Error(ApiError::new(
                ErrorCode::Busy,
                "the window did not answer in time; it may have a dialog open",
            ))
        })
    })
}
