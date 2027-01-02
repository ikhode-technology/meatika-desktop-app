# Meatika for AI agents (MCP)

Meatika ships an [MCP](https://modelcontextprotocol.io) server inside the app. An agent - Claude Code, Claude Desktop, or any other MCP client - starts it as `meatika --mcp` and can then create projects, import media, cut, add titles and captions, keyframe, apply effects, look at frames and export, with the same edit commands the window uses. Nothing extra to install.

## Set it up

Point your client at the Meatika binary with the one argument `--mcp`.

| System | Command |
| --- | --- |
| macOS | `/Applications/Meatika.app/Contents/MacOS/meatika` |
| Windows (installed for you) | `%LOCALAPPDATA%\Programs\Meatika\meatika.exe` |
| Windows (installed for everyone, or the .msi) | `C:\Program Files\Meatika\meatika.exe` |
| Linux (.deb, .rpm, Arch) | `/usr/bin/meatika` |
| Linux (AppImage) | the `.AppImage` file itself |

**Claude Code:**

```sh
claude mcp add meatika -- /Applications/Meatika.app/Contents/MacOS/meatika --mcp
```

**Claude Desktop** (Settings > Developer > Edit Config, `claude_desktop_config.json`), and most other clients, which take the same shape:

```json
{
  "mcpServers": {
    "meatika": {
      "command": "/Applications/Meatika.app/Contents/MacOS/meatika",
      "args": ["--mcp"]
    }
  }
}
```

On Windows, write the path with doubled backslashes in JSON: `"C:\\Program Files\\Meatika\\meatika.exe"`.

## Claude on the web, through meatika.dev

Claude on the web, and the custom connectors of Claude Desktop, reach a server from Anthropic's side, so they need an address on the internet rather than a program to start. That address is the same for everyone: `https://meatika.dev/mcp/`.

1. In Meatika, turn on **Connectors › Claude on the web**, signed in to your Meatika account.
2. In Claude, add the address under **Settings › Connectors › Add custom connector**.
3. Sign in with the same Meatika account and press **Allow**.

Claude can then read the account (name, email, token balance), make speech with its voices, and use every tool below on the projects of the Meatika that is open and signed in to that account.

- Meatika calls out to meatika.dev and asks for work (`meatika-host/src/relay.rs`); nothing on this computer listens to the internet.
- It is off until turned on, and works while Meatika is open. With Meatika closed, the editing tools say so, and the account and speech tools still work.
- What Claude asks and what Meatika answers pass through the meatika.dev server, pictures of the frame included. Connecting directly, as above, passes through no website.
- To end it, turn it off in Meatika or remove the connector in Claude. Changing the account's password ends every connection.

## How it reaches Meatika

`meatika --mcp` works one of two ways, and the `meatika_version` tool says which (`mcp.mode`):

- **Through the window** (`window`). When Meatika is open with **Settings > Automation > Scripts and apps** on, the window writes where its server is, and its token, to `automation.json` in Meatika's config folder (readable only by you). The MCP server finds it and goes through the window's server. This is the safer way while you are editing: the agent cannot open the project you have on screen and save over it, and exports take turns with yours.
- **On its own** (`headless`). Otherwise the MCP server runs Meatika's engine itself, with no window. Nothing has to be open. Every Meatika process locks the project folders it has open (`meatika.lock`, let go on close or when the process dies), so a project open in the window is refused here with a note to turn on Automation and use `--mcp window`, and the window refuses a project an agent has open.

With the default, `--mcp auto`, opening or making a project starts the window when there is none, if **Scripts and apps** is on and there is a screen; where there can be no window it works on its own.

Choose explicitly with `--mcp window` (fail rather than run on its own) or `--mcp headless`; the default is `--mcp auto`. To reach a server elsewhere, set `MEATIKA_API_ADDRESS` (e.g. `127.0.0.1:7420`) and `MEATIKA_API_TOKEN` in the client's `env` for the server.

Either way the agent writes files - projects, exports, frames - only under your home folder. Set `MEATIKA_MCP_ROOTS` (a path list, `:`-separated, `;` on Windows) to allow other folders in headless mode.

Through the window, `project_open` and `project_create` put the project on your screen, and each edit is seen as it is made and can be undone there.

## What the agent can do

Tools are named for what they do, and their argument schemas are generated from the Meatika API's own types, so they carry the same limits and descriptions the engine does.

| Area | Tools |
| --- | --- |
| Projects | `project_list`, `project_create`, `project_open`, `project_save`, `project_close`, `project_set_video` |
| Reading | `timeline_read` (compact: lanes, clips in time order, media, ids), `project_get` (everything), `meatika_version` |
| Media | `media_probe`, `media_import` |
| Editing | `clip_add`, `clips_add_sequence`, `clip_trim`, `clips_split`, `clips_move`, `clips_move_to_new_lane`, `clips_remove`, `clip_update`, `clip_transform`, `clip_speed`, `clip_frame`, `track_add`, `timeline_linkage` |
| Picture | `clip_masks`, `mask_key_set`, `clip_stabilize`, `timeline_background` |
| Titles and captions | `title_add`, `shapes_list` (the Stickers cards and the style each places), `title_style_words` (some words in another colour, weight, size...), `title_clear_word_styles`, `captions_add` (on a caption lane of their own; restyle them all with `edit_apply` and `setCaptionLook`) |
| Keyframes and effects | `keyframe_set`, `keyframe_clear`, `effects_list`, `effect_layer_add`, `effect_key_set` |
| Anything else | `edit_apply` (any edit command, or a batch of them as one undo step), `edit_undo`, `edit_redo` |
| Templates | `template_list`, `template_instantiate` |
| Export | `export_start`, `export_status`, `export_wait` (with progress), `export_cancel` |
| Looking | `preview_frame` (the composited frame as an image), `project_cover` (the project's cover as a PNG), `clips_bounds` (where each title and shape is drawn) |

Edits stay in memory until `project_save`, as in the window. Times are seconds; a keyframe's position is a fraction of its clip (0 to 1); sizes and offsets are fractions of the frame.

## Protocol

MCP over stdio, newline-delimited JSON-RPC 2.0. Both protocol eras are served: the `initialize` handshake (2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05) and the per-request `_meta` of 2026-07-28 with `server/discover`. `ping`, `tools/list`, `tools/call`, progress notifications for `export_wait`, and `notifications/cancelled` are supported. Standard output carries only protocol; the server logs to standard error.

For scripts that do not speak MCP, the same API is served as JSON-RPC lines on a socket from Settings > Automation; see [the developer docs](https://meatika.dev/docs).
