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

use super::Studio;

/// How long an agent's request waits for the window before it gives up:
/// a modal dialog or a long import can hold the window's thread.
const PATIENCE: Duration = Duration::from_secs(120);

impl Studio {
    /// Runs `request` on the project on screen.
    pub fn live_dispatch(&mut self, request: Request) -> Response {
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
        }
        response
    }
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
