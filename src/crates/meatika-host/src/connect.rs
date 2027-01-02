// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Meatika's MCP server added to an AI app's own list of servers, so the
//! app's chat can edit in Meatika: Claude Desktop, Claude Code, Codex,
//! Cursor, Gemini CLI, VS Code and Windsurf, each in the file it reads.
//!
//! Only the `meatika` entry is touched: everything else in the file is
//! read and written back as it was, and a file that is there but does not
//! read is left alone with a word saying so, never replaced. The entry
//! runs this very program with `--mcp`, which edits in the window, and
//! opens it when there is none.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// The name the server is listed under in every app.
const NAME: &str = "meatika";

/// An app Meatika can connect itself to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AiApp {
    /// Anthropic's Claude desktop app.
    ClaudeDesktop,
    /// Claude Code, in a terminal or an editor.
    ClaudeCode,
    /// OpenAI's Codex.
    Codex,
    /// The Cursor editor.
    Cursor,
    /// Google's Gemini CLI.
    Gemini,
    /// Visual Studio Code, with Copilot's agent.
    VsCode,
    /// The Windsurf editor.
    Windsurf,
}

impl AiApp {
    /// Every app, in the order the Settings page lists them.
    pub const ALL: [AiApp; 7] = [
        AiApp::ClaudeDesktop,
        AiApp::ClaudeCode,
        AiApp::Codex,
        AiApp::Cursor,
        AiApp::Gemini,
        AiApp::VsCode,
        AiApp::Windsurf,
    ];

    /// Its name, as its maker writes it.
    pub fn name(self) -> &'static str {
        match self {
            AiApp::ClaudeDesktop => "Claude Desktop",
            AiApp::ClaudeCode => "Claude Code",
            AiApp::Codex => "Codex (ChatGPT)",
            AiApp::Cursor => "Cursor",
            AiApp::Gemini => "Gemini CLI",
            AiApp::VsCode => "VS Code (Copilot)",
            AiApp::Windsurf => "Windsurf",
        }
    }

    /// The file it reads its servers from, under `home` (and, for the
    /// apps that keep it with their settings, `config`, the system's
    /// settings folder: `~/.config`, `~/Library/Application Support` or
    /// `%APPDATA%`).
    pub fn file(self, home: &Path, config: &Path) -> PathBuf {
        match self {
            AiApp::ClaudeDesktop => config.join("Claude").join("claude_desktop_config.json"),
            AiApp::ClaudeCode => home.join(".claude.json"),
            AiApp::Codex => home.join(".codex").join("config.toml"),
            AiApp::Cursor => home.join(".cursor").join("mcp.json"),
            AiApp::Gemini => home.join(".gemini").join("settings.json"),
            AiApp::VsCode => config.join("Code").join("User").join("mcp.json"),
            AiApp::Windsurf => home.join(".codeium").join("windsurf").join("mcp_config.json"),
        }
    }

    /// The key its JSON lists servers under.
    fn key(self) -> &'static str {
        match self {
            AiApp::VsCode => "servers",
            _ => "mcpServers",
        }
    }
}

/// How an AI app stands with Meatika on this computer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Standing {
    /// The app is not on this computer.
    Missing,
    /// It is, and does not know of Meatika.
    Ready,
    /// It lists Meatika, but a program that is no longer this one: an
    /// older copy, or one that was moved.
    Stale,
    /// It lists this Meatika.
    Connected,
}

impl AiApp {
    /// Where the app is had from.
    pub fn site(self) -> &'static str {
        match self {
            AiApp::ClaudeDesktop => "https://claude.com/download",
            AiApp::ClaudeCode => "https://claude.com/product/claude-code",
            AiApp::Codex => "https://openai.com/codex/",
            AiApp::Cursor => "https://cursor.com/download",
            AiApp::Gemini => "https://geminicli.com/",
            AiApp::VsCode => "https://code.visualstudio.com/download",
            AiApp::Windsurf => "https://windsurf.com/download",
        }
    }

    /// Whether the app is on this computer: its program among the commands,
    /// or a folder it made for itself. The file Meatika writes to, which it
    /// makes when there is none, says nothing by itself.
    pub fn is_installed(self, home: &Path, config: &Path) -> bool {
        let (commands, folders): (&[&str], Vec<PathBuf>) = match self {
            AiApp::ClaudeDesktop => (&["claude-desktop"], vec![config.join("Claude")]),
            AiApp::ClaudeCode => (&["claude"], vec![home.join(".claude")]),
            AiApp::Codex => (&["codex"], vec![home.join(".codex")]),
            AiApp::Cursor => (&["cursor"], vec![config.join("Cursor"), home.join(".cursor")]),
            AiApp::Gemini => (&["gemini"], vec![home.join(".gemini")]),
            AiApp::VsCode => (&["code"], vec![config.join("Code").join("User")]),
            AiApp::Windsurf => (&["windsurf"], vec![config.join("Windsurf")]),
        };
        let ours = self.file(home, config);
        commands.iter().any(|name| on_path(name).is_some())
            || folders.iter().any(|folder| {
                std::fs::read_dir(folder)
                    .is_ok_and(|entries| entries.flatten().any(|entry| entry.path() != ours))
            })
    }
}

/// How `app` stands with `program`, this Meatika.
pub fn standing(app: AiApp, home: &Path, config: &Path, program: &Path) -> Standing {
    if !app.is_installed(home, config) {
        return Standing::Missing;
    }
    match listed(app, home, config) {
        None => Standing::Ready,
        Some(command) if Path::new(&command) == program => Standing::Connected,
        Some(_) => Standing::Stale,
    }
}

/// Where the apps keep their files on this computer: the home folder and
/// the system's settings folder.
pub fn places() -> Option<(PathBuf, PathBuf)> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)?;
    let config = if cfg!(windows) {
        std::env::var_os("APPDATA").map_or_else(|| home.join("AppData").join("Roaming"), PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from)
    };
    Some((home, config))
}

/// The program an app should start: this one, or the AppImage it runs
/// from, which outlives the folder it is unpacked to.
pub fn program() -> Option<PathBuf> {
    if let Some(image) = std::env::var_os("APPIMAGE") {
        return Some(PathBuf::from(image));
    }
    std::env::current_exe().ok()
}

/// The server entry for `program`, as JSON apps list it.
fn entry(app: AiApp, program: &Path) -> Value {
    let mut entry = json!({
        "command": program.display().to_string(),
        "args": ["--mcp"],
    });
    if app == AiApp::VsCode {
        entry["type"] = json!("stdio");
    }
    entry
}

/// The program named `name` among the folders commands are found in.
fn on_path(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(&file))
        .find(|path| path.is_file())
}

/// Whether `app` already lists Meatika.
pub fn is_connected(app: AiApp, home: &Path, config: &Path) -> bool {
    listed(app, home, config).is_some()
}

/// The program `app` starts for Meatika, if it lists Meatika.
fn listed(app: AiApp, home: &Path, config: &Path) -> Option<String> {
    let text = std::fs::read_to_string(app.file(home, config)).ok()?;
    if app == AiApp::Codex {
        let header = format!("[mcp_servers.{NAME}]");
        let mut table = text.lines().map(str::trim).skip_while(|line| *line != header);
        table.next()?;
        return Some(
            table
                .take_while(|line| !line.starts_with('['))
                .find_map(|line| {
                    let value = line.strip_prefix("command")?.trim_start().strip_prefix('=')?;
                    serde_json::from_str(value.trim()).ok()
                })
                .unwrap_or_default(),
        );
    }
    let value: Value = serde_json::from_str(&text).ok()?;
    let entry = value.get(app.key())?.get(NAME)?;
    Some(
        entry
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    )
}

/// Takes Meatika out of `app`'s file, the rest left as it was.
pub fn disconnect(app: AiApp, home: &Path, config: &Path) -> Result<(), String> {
    let file = app.file(home, config);
    let text = std::fs::read_to_string(&file)
        .map_err(|error| format!("could not read {}: {error}", file.display()))?;
    let after = if app == AiApp::Codex {
        without_codex(&text)
    } else {
        let mut root: Value = serde_json::from_str(&text).map_err(|error| {
            format!(
                "{} is not JSON Meatika can read ({error}); it was left as it is",
                file.display()
            )
        })?;
        if let Some(servers) = root.get_mut(app.key()).and_then(Value::as_object_mut) {
            servers.remove(NAME);
        }
        let mut text = serde_json::to_string_pretty(&root)
            .map_err(|error| format!("could not write the settings: {error}"))?;
        text.push('\n');
        text
    };
    replace(&file, &after)
}

/// `file` holding `text`, whole or as it was.
fn replace(file: &Path, text: &str) -> Result<(), String> {
    let staged = file.with_extension("meatika-new");
    std::fs::write(&staged, text)
        .and_then(|()| std::fs::rename(&staged, file))
        .map_err(|error| {
            let _ = std::fs::remove_file(&staged);
            format!("could not write {}: {error}", file.display())
        })
}

/// Lists Meatika in `app`'s file, starting `program`: the file it wrote.
/// A Meatika entry already there is brought up to date.
pub fn connect(app: AiApp, home: &Path, config: &Path, program: &Path) -> Result<PathBuf, String> {
    let file = app.file(home, config);
    let before = match std::fs::read_to_string(&file) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("could not read {}: {error}", file.display())),
    };
    let after = if app == AiApp::Codex {
        codex(before.as_deref().unwrap_or(""), program)
    } else {
        let mut root: Value = match before.as_deref().map(str::trim) {
            None | Some("") => Value::Object(Map::new()),
            Some(text) => serde_json::from_str(text).map_err(|error| {
                format!(
                    "{} is not JSON Meatika can read ({error}); it was left as it is",
                    file.display()
                )
            })?,
        };
        let Some(object) = root.as_object_mut() else {
            return Err(format!("{} does not hold an object; it was left as it is", file.display()));
        };
        let servers = object
            .entry(app.key())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(servers) = servers.as_object_mut() else {
            return Err(format!(
                "`{}` in {} is not an object; it was left as it is",
                app.key(),
                file.display()
            ));
        };
        servers.insert(NAME.to_owned(), entry(app, program));
        let mut text = serde_json::to_string_pretty(&root)
            .map_err(|error| format!("could not write the settings: {error}"))?;
        text.push('\n');
        text
    };
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
    }
    replace(&file, &after)?;
    Ok(file)
}

/// Codex's `config.toml` without Meatika's table, every other line as it
/// was.
fn without_codex(text: &str) -> String {
    let header = format!("[mcp_servers.{NAME}]");
    let mut out = String::new();
    let mut skipping = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            skipping = trimmed == header;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Codex's `config.toml` with Meatika's table in it: an old one replaced.
fn codex(text: &str, program: &Path) -> String {
    let header = format!("[mcp_servers.{NAME}]");
    let mut out = without_codex(text);
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    let command = serde_json::to_string(&program.display().to_string()).unwrap_or_default();
    out.push_str(&format!("{header}\ncommand = {command}\nargs = [\"--mcp\"]\n"));
    out
}

/// What to paste into an app Meatika does not know: the usual JSON.
pub fn snippet(program: &Path) -> String {
    serde_json::to_string_pretty(&json!({ "mcpServers": { NAME: entry(AiApp::Cursor, program) } }))
        .unwrap_or_default()
}

/// What to say to an AI so it starts on the project open here: the
/// folder, the tools, and how to reach them when they are not connected
/// yet. In English, which every model reads.
pub fn prompt(program: &Path, project: &str) -> String {
    format!(
        "Edit my video project in Meatika.\n\
         Project folder: {project}\n\n\
         Use the \"{NAME}\" MCP tools: call project_open with that folder as `path`, then \
         timeline_read, and pass the same `path` to every other tool. The project is open in \
         the Meatika window, so I see each change as you make it and can undo it. You can cut, \
         move and trim clips, add and restyle captions, titles, voice-over, sounds, effects \
         and transitions, and export.\n\n\
         If you do not have those tools, add this MCP server first (stdio): \
         \"{}\" --mcp\n\n\
         What I want: ",
        program.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_s_other_servers_and_settings_are_kept() {
        let scratch = tempfile::tempdir().expect("scratch");
        let (home, config) = (scratch.path().join("home"), scratch.path().join("config"));
        let program = Path::new("/opt/Meatika/meatika");
        let file = AiApp::ClaudeDesktop.file(&home, &config);
        std::fs::create_dir_all(file.parent().expect("folder")).expect("folder");
        std::fs::write(
            &file,
            r#"{"theme":"dark","mcpServers":{"other":{"command":"x"}}}"#,
        )
        .expect("written");
        assert!(!is_connected(AiApp::ClaudeDesktop, &home, &config));
        connect(AiApp::ClaudeDesktop, &home, &config, program).expect("connects");
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("read")).expect("json");
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["mcpServers"]["other"]["command"], "x");
        assert_eq!(value["mcpServers"]["meatika"]["command"], "/opt/Meatika/meatika");
        assert_eq!(value["mcpServers"]["meatika"]["args"][0], "--mcp");
        assert!(is_connected(AiApp::ClaudeDesktop, &home, &config));
    }

    #[test]
    fn an_app_stands_by_what_is_really_there() {
        let scratch = tempfile::tempdir().expect("scratch");
        let (home, config) = (scratch.path().join("home"), scratch.path().join("config"));
        let (app, program) = (AiApp::Windsurf, Path::new("/opt/Meatika/meatika"));
        // Written for an app that is not there: still not there.
        connect(app, &home, &config, program).expect("written");
        if on_path("windsurf").is_none() {
            assert_eq!(standing(app, &home, &config, program), Standing::Missing);
        }
        std::fs::create_dir_all(config.join("Windsurf").join("User")).expect("folder");
        assert_eq!(standing(app, &home, &config, program), Standing::Connected);
        assert_eq!(standing(app, &home, &config, Path::new("/new/meatika")), Standing::Stale);
        disconnect(app, &home, &config).expect("taken out");
        assert_eq!(standing(app, &home, &config, program), Standing::Ready);

        let codex = AiApp::Codex.file(&home, &config);
        std::fs::create_dir_all(codex.parent().expect("folder")).expect("folder");
        std::fs::write(&codex, "model = \"x\"\n\n[other]\na = 1\n").expect("written");
        connect(AiApp::Codex, &home, &config, program).expect("connects");
        assert_eq!(
            listed(AiApp::Codex, &home, &config).as_deref(),
            Some("/opt/Meatika/meatika")
        );
        disconnect(AiApp::Codex, &home, &config).expect("taken out");
        assert_eq!(
            std::fs::read_to_string(&codex).expect("read").trim_end(),
            "model = \"x\"\n\n[other]\na = 1"
        );
    }

    #[test]
    fn a_missing_file_is_made_and_an_unreadable_one_is_left_alone() {
        let scratch = tempfile::tempdir().expect("scratch");
        let (home, config) = (scratch.path().join("home"), scratch.path().join("config"));
        let program = Path::new("/opt/meatika");
        let file = connect(AiApp::VsCode, &home, &config, program).expect("connects");
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("read")).expect("json");
        assert_eq!(value["servers"]["meatika"]["type"], "stdio");

        let cursor = AiApp::Cursor.file(&home, &config);
        std::fs::create_dir_all(cursor.parent().expect("folder")).expect("folder");
        std::fs::write(&cursor, "{ not json").expect("written");
        assert!(connect(AiApp::Cursor, &home, &config, program).is_err());
        assert_eq!(std::fs::read_to_string(&cursor).expect("read"), "{ not json");
    }

    #[test]
    fn codex_s_table_is_replaced_and_the_rest_kept() {
        let scratch = tempfile::tempdir().expect("scratch");
        let (home, config) = (scratch.path().join("home"), scratch.path().join("config"));
        let file = AiApp::Codex.file(&home, &config);
        std::fs::create_dir_all(file.parent().expect("folder")).expect("folder");
        std::fs::write(
            &file,
            "model = \"gpt-5\"\n\n[mcp_servers.meatika]\ncommand = \"/old\"\n\n[mcp_servers.other]\ncommand = \"y\"\n",
        )
        .expect("written");
        connect(AiApp::Codex, &home, &config, Path::new("/new/meatika")).expect("connects");
        let text = std::fs::read_to_string(&file).expect("read");
        assert!(text.contains("model = \"gpt-5\""));
        assert!(text.contains("[mcp_servers.other]\ncommand = \"y\""));
        assert!(!text.contains("/old"));
        assert_eq!(text.matches("[mcp_servers.meatika]").count(), 1);
        assert!(text.contains("command = \"/new/meatika\"\nargs = [\"--mcp\"]"));
        assert!(is_connected(AiApp::Codex, &home, &config));
    }
}
