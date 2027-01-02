// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The tools for messages that come to the window by another way than
//! standard input: from an AI on the web, through meatika.dev. Each message
//! is answered by itself, by the window's own server.

use meatika_api::{ApiError, Request};
use serde_json::{Value, json};

use crate::backend::{Backend, Window};
use crate::protocol::Answerer;

/// The longest one tool waits, in seconds: what carries the message over
/// the internet gives up on an answer a little after a minute and a half.
const LONGEST_WAIT: f64 = 50.0;

/// The window's own server, found when the first tool is used and again
/// whenever it was lost.
#[derive(Default)]
struct Found(Option<Window>);

impl Backend for Found {
    fn call(&mut self, request: Request) -> Result<Value, ApiError> {
        if self.0.is_none() {
            self.0 = Some(Window::find().map_err(ApiError::failed)?);
        }
        match &mut self.0 {
            Some(window) => window.call(request),
            None => Err(ApiError::failed("the Meatika window could not be reached")),
        }
    }

    fn describe(&self) -> Value {
        json!({ "mode": "window" })
    }
}

/// Answers MCP messages with what the window's server does.
pub struct Live {
    answerer: Answerer,
    backend: Box<dyn Backend>,
}

impl Default for Live {
    fn default() -> Self {
        Live::new()
    }
}

impl Live {
    /// For the window this process is.
    pub fn new() -> Live {
        Live {
            answerer: Answerer::new(),
            backend: Box::new(Found::default()),
        }
    }

    /// The reply to `message`, or none for one that wants none.
    pub fn answer(&mut self, mut message: Value) -> Option<Value> {
        shorten_wait(&mut message);
        self.answerer.answer(message, self.backend.as_mut())
    }
}

/// An export is waited for a little at a time: the tool says to call again.
fn shorten_wait(message: &mut Value) {
    if message.pointer("/params/name").and_then(Value::as_str) != Some("export_wait") {
        return;
    }
    if let Some(arguments) = message
        .pointer_mut("/params/arguments")
        .and_then(Value::as_object_mut)
    {
        let asked = arguments
            .get("timeoutSeconds")
            .and_then(Value::as_f64)
            .unwrap_or(LONGEST_WAIT);
        arguments.insert("timeoutSeconds".to_owned(), json!(asked.min(LONGEST_WAIT)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backend that answers every request with an empty object.
    struct Idle;

    impl Backend for Idle {
        fn call(&mut self, _request: Request) -> Result<Value, ApiError> {
            Ok(json!({}))
        }

        fn describe(&self) -> Value {
            json!({ "mode": "test" })
        }
    }

    #[test]
    fn a_tool_is_answered_with_no_handshake_before_it() {
        let mut live = Live {
            answerer: Answerer::new(),
            backend: Box::new(Idle),
        };
        let reply = live
            .answer(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "project_list", "arguments": {} },
            }))
            .expect("a reply");
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert!(live.answer(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
    }

    #[test]
    fn an_export_is_not_waited_for_past_what_the_way_there_allows() {
        let mut long = json!({ "params": { "name": "export_wait", "arguments": { "job": "j", "timeoutSeconds": 600 } } });
        shorten_wait(&mut long);
        assert_eq!(long["params"]["arguments"]["timeoutSeconds"], 50.0);
        let mut short = json!({ "params": { "name": "export_wait", "arguments": { "timeoutSeconds": 5 } } });
        shorten_wait(&mut short);
        assert_eq!(short["params"]["arguments"]["timeoutSeconds"], 5.0);
    }
}
