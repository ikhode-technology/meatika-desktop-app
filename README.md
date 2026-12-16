# Meatika native

The Meatika editor as a desktop app (Linux, Windows, macOS) and an Android
app, in Rust. The web editor lives at the repository root and stays; both
share the engine crates here.

This folder is a renamed fork of an upstream open-source editor; `NOTICE` at
the repository root says which, and what was changed.

## Layout

| Path | What it is |
|---|---|
| `src/` | The Cargo workspace: the engine crates and the editor window (`src/crates/meatika`, Slint). See `src/README.md`. |
| `src/patches/` | Patched third-party crates (Skia renderer, wgpu-hal, whisper-rs-sys). Kept as upstream ships them. |
| `android-native/` | The Android app (Kotlin, Compose) over `meatika-mobile`. |
| `assets/` | Icons and packaging (Linux nfpm, Windows installer, Arch). |
| `models/manifest.toml` | The AI models the app downloads on demand, with their checksums. |
| `scripts/` | Icon generation, locale inventory, the model mirror. |
| `docs/` | MCP server, keyboard shortcuts, logging, audio library. |

## Build

Needs Rust 1.95 (pinned in `src/rust-toolchain.toml`), the FFmpeg 7+
development libraries, cmake and a C++ compiler.

```sh
cd native/src
cargo run -p meatika                      # the editor window, debug
cargo run --profile quick -p meatika      # optimised, quick to rebuild
cargo build --profile app -p meatika      # the shipping binary
cargo test
```

On Debian 13: `apt install libavcodec-dev libavformat-dev libavutil-dev
libavfilter-dev libavdevice-dev libswscale-dev libswresample-dev cmake g++
libasound2-dev libxkbcommon-dev libfontconfig1-dev libclang-dev`.
Without `libclang-dev` (clang's own headers) the FFmpeg bindings stop at
`'stddef.h' file not found`; pointing bindgen at GCC's copy works too:
`export BINDGEN_EXTRA_CLANG_ARGS="-I/usr/lib/gcc/x86_64-linux-gnu/14/include"`.

## Services

- The Meatika account: the app signs in to the website's account through
  the Meatika API (Google in the browser, or email and password), and its
  services - the cloud voices, Khmer captions, feedback, GIFs, sounds -
  go there with that sign-in. `MEATIKA_API` (default
  `https://api.meatika.dev`) and `MEATIKA_SITE` (default
  `https://meatika.dev`) point it at a local copy.
- GIFs come from Klipy, as on the website. Its public client key is read
  from `MEATIKA_KLIPY_APP_KEY` (or the website's `NEXT_PUBLIC_KLIPY_APP_KEY`)
  when the app runs, else when it is built: set it for a release build. With
  neither, the GIF shelf says the build has no key.
- Google sign-in uses the desktop Google client, which is kept out of the
  source: a build is given it as `MEATIKA_GOOGLE_CLIENT_ID` and
  `MEATIKA_GOOGLE_CLIENT_SECRET` (at build time, or when the app runs).
  Without them the app offers email sign-in only.
- Sound effects are the website's, from the Meatika API's `/sound-effects`.
- Updates read the GitHub releases of `ikhode-technology/meatika-desktop-app`,
  where the desktop app is published.
- Models come from this repository's `models-v1` release when it exists,
  otherwise from their pinned Hugging Face sources; every file is checked
  against its SHA-256 either way. `scripts/models.py mirror` fills the
  release.

## CI and releases

`.github/workflows/native-ci.yml` at the repository root runs on every push
and pull request that touches `native/` or `engine/`: formatting, locales
and models; Clippy and the tests on Linux; builds on macOS and Windows; and
the web editor's engine built for WebAssembly from these crates.

The desktop app is published from `ikhode-technology/meatika-desktop-app`,
which holds this folder at its root. There, `.github/workflows/release.yml`
runs on a `v*` tag matching `src/Cargo.toml`'s version, builds every
platform with `build-app.yml` and leaves a draft release with the bundles,
`manifest.json` and `SHA256SUMS`. The repository's Actions secrets
`MEATIKA_GOOGLE_CLIENT_ID`, `MEATIKA_GOOGLE_CLIENT_SECRET` and
`MEATIKA_KLIPY_APP_KEY` go into the build; the Apple and Windows signing
secrets are optional.
