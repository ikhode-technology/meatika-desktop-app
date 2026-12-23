// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The AI page: a chat with a model of the user's choosing - Claude,
//! ChatGPT, Gemini, Kimi, Qwen, GLM, DeepSeek, MiniMax or Mistral, with the
//! user's own key - that edits the project on screen with the editor's
//! tools: the same tools `meatika --mcp` gives an agent, run here against
//! the window's project live (see `studio::live`), so every change is
//! drawn as it lands and undone as one of the user's own.
//!
//! The model is not limited to what the editor has. It can write a new
//! effect, look, transition or motion graphic as a shader, a caption style
//! or a text style, and choose sound effects from the library to fit what
//! it sees in frames it asks for.
//!
//! The conversation runs on a thread of its own; only its news comes here.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::i18n::t;
use crate::panes::Msg;
use crate::studio::Studio;

/// The most model turns one message may take: tool calls and answers.
const MOST_STEPS: usize = 40;

/// How long a model may take to answer one turn.
const PATIENCE: Duration = Duration::from_secs(300);

/// What a provider speaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dialect {
    /// Anthropic's Messages API.
    Anthropic,
    /// The chat completions most others offer.
    OpenAi,
}

/// A provider: its id, its name, how it is spoken to, and where.
struct Provider {
    id: &'static str,
    name: &'static str,
    dialect: Dialect,
    base: &'static str,
    model: &'static str,
}

/// The providers, as the website's chat offers them.
const PROVIDERS: &[Provider] = &[
    Provider {
        id: "anthropic",
        name: "Claude (Anthropic)",
        dialect: Dialect::Anthropic,
        base: "https://api.anthropic.com/v1",
        model: "claude-opus-5-5",
    },
    Provider {
        id: "openai",
        name: "ChatGPT (OpenAI)",
        dialect: Dialect::OpenAi,
        base: "https://api.openai.com/v1",
        model: "gpt-5",
    },
    Provider {
        id: "gemini",
        name: "Gemini",
        dialect: Dialect::OpenAi,
        base: "https://generativelanguage.googleapis.com/v1beta/openai",
        model: "gemini-3.5-flash",
    },
    Provider {
        id: "kimi",
        name: "Kimi (Moonshot)",
        dialect: Dialect::OpenAi,
        base: "https://api.moonshot.ai/v1",
        model: "kimi-k3",
    },
    Provider {
        id: "qwen",
        name: "Qwen (DashScope)",
        dialect: Dialect::OpenAi,
        base: "https://dashscope-us.aliyuncs.com/compatible-mode/v1",
        model: "qwen-plus",
    },
    Provider {
        id: "glm",
        name: "GLM (Zhipu)",
        dialect: Dialect::OpenAi,
        base: "https://open.bigmodel.cn/api/paas/v4",
        model: "glm-5.2",
    },
    Provider {
        id: "deepseek",
        name: "DeepSeek",
        dialect: Dialect::OpenAi,
        base: "https://api.deepseek.com",
        model: "deepseek-v4-pro",
    },
    Provider {
        id: "minimax",
        name: "MiniMax",
        dialect: Dialect::OpenAi,
        base: "https://api.minimaxi.com/v1",
        model: "MiniMax-M3",
    },
    Provider {
        id: "mistral",
        name: "Mistral",
        dialect: Dialect::OpenAi,
        base: "https://api.mistral.ai/v1",
        model: "mistral-large-latest",
    },
];

/// What the model is told before anything else.
const SYSTEM: &str = "You are Meatika's editing assistant, inside the Meatika video editor. \
You edit the user's project with the tools you have, and you say briefly what you did.\n\
\n\
How to work:\n\
- Start with timeline_read on the project to see its tracks, clips and times. Use preview_frame \
to look at moments when what is on screen matters (where a title fits, what a sound should be).\n\
- Prefer what exists: effects_list, captions_styles, shapes_list, sounds_search. When nothing \
fits, make it: effect_create writes a new effect, colour look, transition or motion graphic as \
a WGSL shader (read a built-in with effects_source first, and fix and retry if it does not \
compile); captions_style_create and text_style_create make new styles.\n\
- A motion graphic is an effect that draws over sample(uv), animated by frame.clip_time, laid \
over the span it belongs to with effect_layer_add.\n\
- Sound effects: find the moments (cuts, titles landing, zooms, reveals), sounds_search for \
each, sounds_fetch, media_import, then clip_add on an audio lane at that moment; keep them \
short and not too loud.\n\
- Captions: captions_transcribe a clip with a speech model (models_list) and wait with \
export_wait, then captions_place with a style; or captions_import an .srt, \
or captions_add for words you have. Restyle those there with captions_restyle (style, \
placement, size), reword them with captions_edit, move them with clips_move; they follow the \
audio under them.\n\
- Voice-over: speech_speak with a voice from models_list, export_wait, media_import, \
clip_add, and captions_add over it when captions are wanted.\n\
- Every change is one undo step for the user; do not save the project unless asked.\n\
- Times are in seconds. Answer in the language the user writes in.";

/// A model's turn, read: what it said and the tools it asked for.
struct Turn {
    text: String,
    calls: Vec<Call>,
    /// The turn as the provider sent it, to send back with the answers.
    message: Value,
    /// Why it stopped, when that is worth saying.
    refused: bool,
}

struct Call {
    id: String,
    name: String,
    arguments: Value,
}

/// News from the conversation's thread.
#[derive(Debug)]
pub enum ChatMsg {
    Send(String),
    Stop,
    Clear,
    Provider(i32),
    Model(String),
    Key(String),
    /// A line to show: who said it (see `ChatLine::role`), and what.
    Line(i32, String),
    /// What the model is doing now.
    Status(String),
    /// The conversation as it stands after a message, or why it stopped.
    Done(Result<Vec<Value>, String>),
}

/// The page's state.
#[derive(Default)]
pub struct ChatPane {
    lines: Vec<(i32, String)>,
    busy: bool,
    status: String,
    provider: usize,
    models: std::collections::BTreeMap<String, String>,
    keys: std::collections::BTreeMap<String, String>,
    /// The conversation so far, in the provider's own form.
    history: Vec<Value>,
    /// The provider `history` is in.
    history_of: Option<usize>,
    stop: Arc<AtomicBool>,
    /// When the AI apps' setup files were last read, and for which project.
    seen: std::cell::RefCell<Option<(std::time::Instant, String)>>,
}

fn settings_file(config: &std::path::Path) -> PathBuf {
    config.join("ai-chat.json")
}

/// The keys, kept apart from the rest and readable by this account alone.
fn keys_file(config: &std::path::Path) -> PathBuf {
    config.join("ai-keys.json")
}

/// `text` written where only this account can read it.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options.open(path)?.write_all(text.as_bytes())
}

impl ChatPane {
    /// The page with the choices kept in `config`.
    pub fn with_saved(config: &std::path::Path) -> ChatPane {
        let mut pane = ChatPane::default();
        if let Ok(text) = std::fs::read_to_string(settings_file(config))
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            if let Some(id) = value["provider"].as_str() {
                pane.provider = PROVIDERS.iter().position(|p| p.id == id).unwrap_or(0);
            }
            if let Some(models) = value["models"].as_object() {
                for (id, model) in models {
                    if let Some(model) = model.as_str() {
                        pane.models.insert(id.clone(), model.to_owned());
                    }
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(keys_file(config))
            && let Ok(keys) = serde_json::from_str::<std::collections::BTreeMap<String, String>>(&text)
        {
            pane.keys = keys;
        }
        pane
    }

    fn save(&self, studio: &Studio) {
        let settings = json!({
            "provider": PROVIDERS[self.provider].id,
            "models": self.models,
        });
        let config = &studio.host.dirs.config;
        let _ = std::fs::create_dir_all(config);
        let _ = std::fs::write(settings_file(config), settings.to_string());
        if let Ok(keys) = serde_json::to_string(&self.keys)
            && let Err(error) = write_private(&keys_file(config), &keys)
        {
            log::warn!("ai chat: could not keep the key: {error}");
        }
    }

    fn model(&self) -> String {
        let provider = &PROVIDERS[self.provider];
        self.models
            .get(provider.id)
            .filter(|model| !model.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| provider.model.to_owned())
    }

    fn key(&self) -> Option<String> {
        self.keys
            .get(PROVIDERS[self.provider].id)
            .filter(|key| !key.trim().is_empty())
            .cloned()
    }

    /// Handles one message.
    pub fn update(&mut self, msg: ChatMsg, studio: &mut Studio) {
        match msg {
            ChatMsg::Provider(index) => {
                if let Some(index) = usize::try_from(index).ok().filter(|i| *i < PROVIDERS.len()) {
                    self.provider = index;
                    self.save(studio);
                }
            }
            ChatMsg::Model(model) => {
                self.models.insert(PROVIDERS[self.provider].id.to_owned(), model.trim().to_owned());
                self.save(studio);
            }
            ChatMsg::Key(key) => {
                self.keys.insert(PROVIDERS[self.provider].id.to_owned(), key.trim().to_owned());
                self.save(studio);
            }
            ChatMsg::Clear => {
                self.lines.clear();
                self.history.clear();
                self.history_of = None;
            }
            ChatMsg::Stop => {
                self.stop.store(true, Ordering::Relaxed);
                self.status = t("aiChat.stopping");
            }
            ChatMsg::Line(role, text) => self.lines.push((role, text)),
            ChatMsg::Status(status) => self.status = status,
            ChatMsg::Done(result) => {
                self.busy = false;
                self.status.clear();
                match result {
                    Ok(history) => self.history = history,
                    Err(why) => self.lines.push((3, why)),
                }
            }
            ChatMsg::Send(text) => self.send(text, studio),
        }
    }

    fn send(&mut self, text: String, studio: &mut Studio) {
        let text = text.trim().to_owned();
        if text.is_empty() || self.busy {
            return;
        }
        let Some(path) = studio.session.as_ref().map(|session| session.path().to_owned()) else {
            self.lines.push((3, t("aiChat.openProject")));
            return;
        };
        let Some(key) = self.key() else {
            self.lines.push((3, t("aiChat.needKey")));
            return;
        };
        if self.history_of != Some(self.provider) {
            // Another provider cannot read this one's turns: start afresh.
            self.history.clear();
            self.history_of = Some(self.provider);
        }
        self.lines.push((0, text.clone()));
        self.busy = true;
        self.status = t("aiChat.thinking");
        self.stop = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&self.stop);
        let provider = self.provider;
        let model = self.model();
        let history = self.history.clone();
        let dirs = studio.host.dirs.clone();
        let open = studio.host.open_projects.clone();
        let started = std::thread::Builder::new()
            .name("meatika ai chat".into())
            .spawn(move || {
                let result = converse(provider, &key, &model, history, &text, &path, dirs, open, &stop);
                tell(ChatMsg::Done(result));
            });
        if let Err(error) = started {
            self.busy = false;
            self.lines.push((3, error.to_string()));
        }
    }

    /// The page as the window shows it.
    pub fn publish(&self, app: &crate::ui::App, studio: &Studio) {
        use slint::ComponentHandle;
        let chat = app.global::<crate::ui::AiChat>();
        chat.set_lines(slint::ModelRc::new(slint::VecModel::from(
            self.lines
                .iter()
                .map(|(role, text)| crate::ui::ChatLine { role: *role, text: text.as_str().into() })
                .collect::<Vec<_>>(),
        )));
        chat.set_busy(self.busy);
        chat.set_status(self.status.as_str().into());
        chat.set_project_open(studio.session.is_some());
        chat.set_providers(slint::ModelRc::new(slint::VecModel::from(
            PROVIDERS
                .iter()
                .map(|p| slint::SharedString::from(p.name))
                .collect::<Vec<_>>(),
        )));
        self.publish_own_ai(&chat, studio);
        chat.set_provider(self.provider as i32);
        chat.set_model(self.model().into());
        chat.set_has_key(self.key().is_some());
    }
}

impl ChatPane {
    /// The page for the person's own AI app: which apps Meatika is in,
    /// and what to copy for one it does not know.
    fn publish_own_ai(&self, chat: &crate::ui::AiChat, studio: &Studio) {
        use meatika_host::connect;
        let path = studio
            .session
            .as_ref()
            .map(|session| session.path().to_owned())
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
        chat.set_apps(slint::ModelRc::new(slint::VecModel::from(
            connect::AiApp::ALL
                .iter()
                .map(|app| slint::SharedString::from(app.name()))
                .collect::<Vec<_>>(),
        )));
        chat.set_apps_connected(slint::ModelRc::new(slint::VecModel::from(
            connect::AiApp::ALL
                .iter()
                .map(|app| {
                    places
                        .as_ref()
                        .is_some_and(|(home, config)| connect::is_connected(*app, home, config))
                })
                .collect::<Vec<_>>(),
        )));
        chat.set_setup(
            program
                .as_deref()
                .map(connect::snippet)
                .unwrap_or_default()
                .into(),
        );
        chat.set_prompt(
            match (&program, path.is_empty()) {
                (Some(program), false) => connect::prompt(program, &path),
                _ => String::new(),
            }
            .into(),
        );
        chat.set_project_path(path.into());
    }

    /// The apps' setup is to be read again at the next publish: one was
    /// just connected.
    pub fn look_again(&self) {
        *self.seen.borrow_mut() = None;
    }
}

/// Hands `msg` to the window.
fn tell(msg: ChatMsg) {
    crate::host::on_ui(move |studio, _, _| studio.handle(Msg::AiChat(msg)));
}

/// One message's whole exchange: the model's turns and the tools it calls,
/// until it answers without a tool. The conversation after it.
#[allow(clippy::too_many_arguments)]
fn converse(
    provider: usize,
    key: &str,
    model: &str,
    mut history: Vec<Value>,
    text: &str,
    path: &str,
    dirs: meatika_host::AppDirs,
    open: meatika_api::OpenProjects,
    stop: &AtomicBool,
) -> Result<Vec<Value>, String> {
    let provider = &PROVIDERS[provider];
    let toolbox = meatika_mcp::tools::Toolbox::new();
    let tools = toolbox.list();
    let mut api = meatika_api::Api::with_dirs(dirs, Arc::new(|_| {}));
    api.share_open_projects(open);
    api.share_live(crate::studio::live::forwarder());
    let mut backend = meatika_mcp::Headless::with_api(api);
    let system = format!("{SYSTEM}\n\nThe project open in the editor is at: {path}\nPass it as `path` to every tool that takes one.");
    history.push(match provider.dialect {
        Dialect::Anthropic => json!({ "role": "user", "content": text }),
        Dialect::OpenAi => json!({ "role": "user", "content": text }),
    });
    for _ in 0..MOST_STEPS {
        if stop.load(Ordering::Relaxed) {
            return Ok(history);
        }
        let turn = match provider.dialect {
            Dialect::Anthropic => anthropic_turn(provider, key, model, &system, &tools, &history)?,
            Dialect::OpenAi => openai_turn(provider, key, model, &system, &tools, &history)?,
        };
        history.push(turn.message.clone());
        if !turn.text.trim().is_empty() {
            tell(ChatMsg::Line(1, turn.text.trim().to_owned()));
        }
        if turn.refused {
            tell(ChatMsg::Line(3, t("aiChat.refused")));
            return Ok(history);
        }
        if turn.calls.is_empty() {
            return Ok(history);
        }
        let mut results = Vec::new();
        for call in &turn.calls {
            let title = toolbox
                .find(&call.name)
                .map_or(call.name.as_str(), |(tool, _)| tool.title);
            tell(ChatMsg::Line(2, title.to_owned()));
            tell(ChatMsg::Status(format!("{title}…")));
            let cancelled = AtomicBool::new(false);
            let outcome = toolbox.call(
                &call.name,
                call.arguments.clone(),
                meatika_mcp::tools::Context {
                    backend: &mut backend,
                    cancelled: &cancelled,
                    progress: None,
                },
            );
            let (content, is_error) = match outcome {
                Some(outcome) => (outcome.content, outcome.is_error),
                None => (
                    vec![json!({ "type": "text", "text": format!("there is no tool `{}`", call.name) })],
                    true,
                ),
            };
            results.push((call, content, is_error));
        }
        tell(ChatMsg::Status(t("aiChat.thinking")));
        match provider.dialect {
            Dialect::Anthropic => {
                // Every answer in one message, as the API asks.
                let blocks: Vec<Value> = results
                    .into_iter()
                    .map(|(call, content, is_error)| {
                        json!({
                            "type": "tool_result",
                            "tool_use_id": call.id,
                            "content": anthropic_content(content),
                            "is_error": is_error,
                        })
                    })
                    .collect();
                history.push(json!({ "role": "user", "content": blocks }));
            }
            Dialect::OpenAi => {
                for (call, content, _) in results {
                    history.push(json!({
                        "role": "tool",
                        "tool_call_id": call.id,
                        "content": plain_text(&content),
                    }));
                }
            }
        }
    }
    tell(ChatMsg::Line(3, t("aiChat.tooManySteps")));
    Ok(history)
}

/// MCP content as Anthropic's tool result content: text and pictures.
fn anthropic_content(content: Vec<Value>) -> Vec<Value> {
    content
        .into_iter()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => Some(json!({ "type": "text", "text": block["text"] })),
            Some("image") => Some(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": block["mimeType"].as_str().unwrap_or("image/png"),
                    "data": block["data"],
                },
            })),
            _ => None,
        })
        .collect()
}

/// MCP content as text, a picture said rather than shown.
fn plain_text(content: &[Value]) -> String {
    content
        .iter()
        .map(|block| match block["type"].as_str() {
            Some("text") => block["text"].as_str().unwrap_or_default().to_owned(),
            Some("image") => "[a frame was rendered; this model is not shown pictures]".to_owned(),
            _ => String::new(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where `provider` is reached: `MEATIKA_AI_BASE` in its place, for a
/// developer's stand-in server, as `MEATIKA_API` is for Meatika's own.
fn base(provider: &Provider) -> String {
    std::env::var("MEATIKA_AI_BASE")
        .ok()
        .filter(|base| !base.trim().is_empty())
        .unwrap_or_else(|| provider.base.to_owned())
}

/// `body` posted to `url` with `headers`; the answer's JSON.
fn post(url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value, String> {
    let body = body.to_string();
    let answer = meatika_host::net::post_json(
        url,
        Duration::from_secs(20),
        PATIENCE,
        meatika_host::net::Trust::System,
        &|request| headers.iter().fold(request, |request, (name, value)| request.set(name, value)),
        &body,
    );
    match answer {
        Ok(response) => {
            let text = response.into_string().map_err(|error| error.to_string())?;
            serde_json::from_str(&text).map_err(|error| format!("the model's answer did not read: {error}"))
        }
        Err(failure) => Err(match failure.error {
            meatika_host::ureq::Error::Status(code, response) => {
                let text = response.into_string().unwrap_or_default();
                let said = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|value| {
                        value
                            .pointer("/error/message")
                            .or_else(|| value.pointer("/message"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or(text);
                match code {
                    401 | 403 => format!("{} ({code}): {said}", t("aiChat.badKey")),
                    _ => format!("{code}: {said}"),
                }
            }
            _ => format!("{}: {failure}", t("account.unreachable")),
        }),
    }
}

/// One turn of Anthropic's Messages API.
fn anthropic_turn(
    provider: &Provider,
    key: &str,
    model: &str,
    system: &str,
    tools: &[Value],
    history: &[Value],
) -> Result<Turn, String> {
    let tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool["name"],
                "description": tool["description"],
                "input_schema": tool["inputSchema"],
            })
        })
        .collect();
    let mut body = json!({
        "model": model,
        "max_tokens": 16000,
        "system": system,
        "tools": tools,
        "messages": history,
    });
    let fallbacks = model.starts_with("claude-opus-5")
        || model.starts_with("claude-sonnet-5-5")
        || model.starts_with("claude-fable-5");
    let mut headers = vec![
        ("x-api-key", key),
        ("anthropic-version", "2026-10-21"),
    ];
    if fallbacks {
        // A request a safety classifier declines is answered by another
        // model, chosen by the API, rather than not at all.
        body["fallbacks"] = json!("default");
        headers.push(("anthropic-beta", "server-side-fallback-2026-07-01"));
    }
    let answer = post(&format!("{}/messages", base(provider)), &headers, &body)?;
    let content = answer["content"].as_array().cloned().unwrap_or_default();
    let mut text = String::new();
    let mut calls = Vec::new();
    for block in &content {
        match block["type"].as_str() {
            Some("text") => {
                text.push_str(block["text"].as_str().unwrap_or_default());
                text.push('\n');
            }
            Some("tool_use") => calls.push(Call {
                id: block["id"].as_str().unwrap_or_default().to_owned(),
                name: block["name"].as_str().unwrap_or_default().to_owned(),
                arguments: block["input"].clone(),
            }),
            _ => {}
        }
    }
    Ok(Turn {
        text,
        calls,
        // The content whole - thinking blocks included - goes back as sent.
        message: json!({ "role": "assistant", "content": content }),
        refused: answer["stop_reason"] == "refusal",
    })
}

/// One turn of an OpenAI-style chat completion.
fn openai_turn(
    provider: &Provider,
    key: &str,
    model: &str,
    system: &str,
    tools: &[Value],
    history: &[Value],
) -> Result<Turn, String> {
    let tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool["name"],
                    "description": tool["description"],
                    "parameters": tool["inputSchema"],
                },
            })
        })
        .collect();
    let mut messages = vec![json!({ "role": "system", "content": system })];
    messages.extend(history.iter().cloned());
    let body = json!({ "model": model, "messages": messages, "tools": tools });
    let bearer = format!("Bearer {key}");
    let answer = post(
        &format!("{}/chat/completions", base(provider)),
        &[("Authorization", bearer.as_str())],
        &body,
    )?;
    let message = answer
        .pointer("/choices/0/message")
        .cloned()
        .ok_or_else(|| t("aiChat.noAnswer"))?;
    let text = message["content"].as_str().unwrap_or_default().to_owned();
    let calls = message["tool_calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .map(|call| Call {
                    id: call["id"].as_str().unwrap_or_default().to_owned(),
                    name: call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    arguments: call
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .and_then(|text| serde_json::from_str(text).ok())
                        .unwrap_or(Value::Null),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut kept = json!({ "role": "assistant", "content": message["content"] });
    if let Some(tool_calls) = message.get("tool_calls").filter(|calls| !calls.is_null()) {
        kept["tool_calls"] = tool_calls.clone();
    }
    Ok(Turn {
        text,
        calls,
        message: kept,
        refused: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_goes_to_claude_as_an_image_and_to_others_as_words() {
        let content = vec![
            json!({ "type": "text", "text": "a frame" }),
            json!({ "type": "image", "data": "AAAA", "mimeType": "image/png" }),
        ];
        let claude = anthropic_content(content.clone());
        assert_eq!(claude[1]["source"]["data"], "AAAA");
        assert_eq!(claude[1]["source"]["media_type"], "image/png");
        assert!(plain_text(&content).contains("not shown pictures"));
    }

    #[test]
    fn every_provider_has_a_name_an_address_and_a_model() {
        for provider in PROVIDERS {
            assert!(provider.base.starts_with("https://"), "{}", provider.id);
            assert!(!provider.model.is_empty() && !provider.name.is_empty());
        }
        assert_eq!(PROVIDERS[0].dialect, Dialect::Anthropic);
    }
}
