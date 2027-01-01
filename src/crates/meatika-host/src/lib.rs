// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Meatika contributors

//! What the editor window needs that is not the edit itself.
//!
//! The edit lives in `meatika-doc`, pixels in `meatika-render` and
//! `meatika-export`, files in `meatika-media`. This crate is the layer the
//! window talks to: it opens a project folder as a [`session::Session`],
//! keeps the recents list, caches waveforms and filmstrips beside the
//! project, composites the paused monitor's true frame, plays the audible
//! clips, finds the masks behind cutouts, measures the camera shake stabilized
//! clips take out, packs templates, and holds the
//! one-at-a-time slots for long jobs.
//!
//! The window calls these functions in-process, and the doctrine is that
//! no editing decision is made here. If a function starts deciding what an
//! edit means, it belongs in `meatika-doc`.
//!
//! Nothing here knows about a window. Long work reports through callbacks
//! and cancels through flags, and the caller decides which thread it runs on.

pub mod account;
pub mod awake;
pub mod brush;
pub mod capcut;
pub mod caption_styles;
pub mod captions;
pub mod connect;
pub mod cards;
pub mod cloud;
pub mod consolidate;
pub mod crash;
pub mod cutout;
pub mod dirs;
#[cfg(test)]
mod earlier_project_tests;
pub mod enhance;
pub mod export;
pub mod export_apart;
pub mod gifs;
pub mod graphics;
pub mod jobs;
pub mod lock;
pub mod logs;
pub mod machine;
pub mod media;
pub mod memory;
pub mod models;
pub mod net;
/// The HTTP client `net` answers with, for a caller that reads a failure's body.
pub use ureq;
pub mod package;
pub mod packs;
pub mod playback;
pub mod preview;
#[cfg(test)]
mod project_save_tests;
pub mod projects;
pub mod proxy;
pub mod record;
pub mod reverse;
mod route;
pub mod session;
pub mod sounds;
pub mod spacing;
pub mod srt;
pub mod stabilize;
pub mod templates;
#[cfg(test)]
mod test_doc;
pub mod titles;
pub mod tunnel;
pub mod updates;
pub mod voices;

pub use brush::{Brushes, RegionRequest};
pub use cutout::{AnalyseRequest, Cutouts};
pub use dirs::AppDirs;
pub use enhance::{EnhanceRequest, Enhancers};
pub use jobs::{Job, SingleFlight};
pub use projects::ProjectInfo;
pub use reverse::{ReverseRequest, Reversers};
pub use session::{Change, ProjectSettings, Session};
pub use stabilize::{StabilizeRequest, Stabilizers};
pub use titles::{TitleClip, Titles};

/// The one scheduler every decode for the screen goes through: the
/// monitor's frames and the frames ahead of the playhead first, then
/// filmstrips, the bin's artwork and proxies in turn, on a few threads
/// with one always kept clear of the background work. Owns the reader
/// pool the monitors read; see `meatika_media::Prefetcher`.
pub fn scheduler() -> &'static std::sync::Arc<meatika_media::Prefetcher> {
    static SCHEDULER: std::sync::OnceLock<std::sync::Arc<meatika_media::Prefetcher>> =
        std::sync::OnceLock::new();
    SCHEDULER.get_or_init(|| {
        std::sync::Arc::new(meatika_media::Prefetcher::with_defaults(
            // The frame cache is a share of the machine's memory, not one
            // size for a small laptop and a workstation alike.
            std::sync::Arc::new(meatika_media::ReaderPool::sized_for(memory::total())),
        ))
    })
}
