// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The GIF shelf on the Stickers page: Klipy's trending GIFs, or what a
//! search finds, as stills; a click downloads the animated GIF into the
//! project and lays it on the timeline at the playhead.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use meatika_core::Halt;
use meatika_host::gifs::{self, Gif};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::i18n::tf;
use crate::panes::Msg;
use crate::studio::Studio;
use crate::ui::GifCardData;

/// Where the shelf stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shelf {
    /// Not asked for yet.
    #[default]
    Idle,
    Loading,
    Ready,
    /// Klipy could not be reached.
    Offline,
    /// This build has no Klipy key.
    Unconfigured,
}

/// Everything that happens to the GIF shelf.
#[derive(Debug)]
pub enum GifsMsg {
    /// The Stickers page came up: the first page is asked for, once.
    Shown,
    /// A search typed and sent; empty is what is trending.
    Search(String),
    /// The end of the grid reached: the next page.
    More,
    /// A page came: the asking it answers, its number, and the GIFs.
    Loaded(u32, u32, Result<(Vec<Gif>, bool), String>),
    /// A still came, decoded.
    Still(u64, Option<SharedPixelBuffer<Rgba8Pixel>>),
    /// A card clicked: the GIF downloaded and placed.
    Add(String),
    Fetching(u64, f32),
    Fetched(u64, Result<std::path::PathBuf, Halt>),
}

/// The shelf's state.
#[derive(Default)]
pub struct GifsPane {
    pub shelf: Shelf,
    query: String,
    page: u32,
    more: bool,
    /// Which asking is current: an answer to an older one is dropped.
    asking: u32,
    gifs: Vec<Gif>,
    stills: HashMap<u64, slint::Image>,
    asked: HashSet<u64>,
    fetching: HashMap<u64, f32>,
    cancel: Arc<AtomicBool>,
}

impl GifsPane {
    /// Applies one message.
    pub fn update(&mut self, msg: GifsMsg, studio: &mut Studio) {
        match msg {
            GifsMsg::Shown => {
                if matches!(self.shelf, Shelf::Idle | Shelf::Offline) {
                    self.ask(String::new(), 1, studio);
                }
            }
            GifsMsg::Search(query) => {
                let query = query.trim().to_owned();
                if query == self.query && self.shelf == Shelf::Ready {
                    return;
                }
                self.ask(query, 1, studio);
            }
            GifsMsg::More => {
                if self.shelf == Shelf::Ready && self.more {
                    self.more = false;
                    self.ask(self.query.clone(), self.page + 1, studio);
                }
            }
            GifsMsg::Loaded(asking, _, _) if asking != self.asking => {}
            GifsMsg::Loaded(_, page, Ok((found, more))) => {
                if page == 1 {
                    self.gifs.clear();
                }
                let known: HashSet<u64> = self.gifs.iter().map(|gif| gif.id).collect();
                let fresh: Vec<Gif> = found
                    .into_iter()
                    .filter(|gif| !known.contains(&gif.id))
                    .collect();
                self.gifs.extend(fresh.iter().cloned());
                self.page = page;
                self.more = more;
                self.shelf = Shelf::Ready;
                self.stills_for(fresh);
            }
            GifsMsg::Loaded(_, page, Err(why)) => {
                log::warn!("gifs: Klipy's page {page} did not come: {why}");
                if page == 1 {
                    self.shelf = Shelf::Offline;
                } else {
                    self.more = true;
                }
            }
            GifsMsg::Still(id, Some(pixels)) => {
                self.stills.insert(id, slint::Image::from_rgba8(pixels));
            }
            GifsMsg::Still(_, None) => {}
            GifsMsg::Add(card) => {
                let Some(gif) = card
                    .parse::<u64>()
                    .ok()
                    .and_then(|id| self.gifs.iter().find(|gif| gif.id == id).cloned())
                else {
                    return;
                };
                if self.fetching.contains_key(&gif.id) {
                    return;
                }
                self.fetching.insert(gif.id, 0.0);
                let dirs = studio.host.dirs.clone();
                let cancel = Arc::clone(&self.cancel);
                let id = gif.id;
                crate::host::spawn_long(
                    move || {
                        gifs::fetch(&dirs, &gif, &cancel, &mut |received, total| {
                            if total > 0 {
                                let done = (received as f32 / total as f32).clamp(0.0, 1.0);
                                crate::host::on_ui(move |studio, _, _| {
                                    studio.handle(Msg::Gifs(GifsMsg::Fetching(id, done)));
                                });
                            }
                        })
                    },
                    move |studio, _, _, result| {
                        studio.handle(Msg::Gifs(GifsMsg::Fetched(id, result)));
                    },
                );
            }
            GifsMsg::Fetching(id, done) => {
                if let Some(progress) = self.fetching.get_mut(&id) {
                    *progress = done;
                }
            }
            GifsMsg::Fetched(id, result) => {
                self.fetching.remove(&id);
                let name = self
                    .gifs
                    .iter()
                    .find(|gif| gif.id == id)
                    .map(|gif| {
                        if gif.title.is_empty() {
                            format!("GIF {id}")
                        } else {
                            gif.title.clone()
                        }
                    })
                    .unwrap_or_else(|| format!("GIF {id}"));
                match result {
                    Ok(path) => {
                        let start = f64::from(studio.playhead.max(0.0));
                        studio.place_file(&name, &path, "media", None, start);
                    }
                    Err(Halt::Cancelled) => {}
                    Err(Halt::Failed(why)) => {
                        studio.notify(&tf("sounds.downloadFailed", &[&name, &why]), true);
                    }
                }
            }
        }
    }

    /// Asks Klipy for a page, unless this build has no key.
    fn ask(&mut self, query: String, page: u32, studio: &Studio) {
        if !gifs::configured() {
            self.shelf = Shelf::Unconfigured;
            return;
        }
        self.asking = self.asking.wrapping_add(1);
        let asking = self.asking;
        if page == 1 {
            self.shelf = Shelf::Loading;
            self.query = query.clone();
        }
        let dirs = studio.host.dirs.clone();
        crate::host::spawn_long(
            move || gifs::page(&dirs, &query, page),
            move |studio, _, _, result| {
                studio.handle(Msg::Gifs(GifsMsg::Loaded(asking, page, result)));
            },
        );
    }

    /// Fetches and decodes `fresh`'s stills on one worker, one at a time,
    /// each sent to the window as it is ready.
    fn stills_for(&mut self, fresh: Vec<Gif>) {
        let wanted: Vec<Gif> = fresh
            .into_iter()
            .filter(|gif| self.asked.insert(gif.id))
            .collect();
        if wanted.is_empty() {
            return;
        }
        let started = std::thread::Builder::new()
            .name("meatika gif stills".to_owned())
            .spawn(move || {
                for gif in wanted {
                    let pixels = gifs::thumbnail(&gif).ok().and_then(|bytes| {
                        let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
                        Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                            image.as_raw(),
                            image.width(),
                            image.height(),
                        ))
                    });
                    let id = gif.id;
                    crate::host::on_ui(move |studio, _, _| {
                        studio.handle(Msg::Gifs(GifsMsg::Still(id, pixels)));
                    });
                }
            });
        if let Err(why) = started {
            log::warn!("gifs: could not start a thread for the stills: {why}");
        }
    }

    /// The cards, in the order Klipy gave them.
    pub fn cards(&self) -> Vec<GifCardData> {
        self.gifs
            .iter()
            .map(|gif| GifCardData {
                id: gif.id.to_string().into(),
                title: gif.title.as_str().into(),
                still: self.stills.get(&gif.id).cloned().unwrap_or_default(),
                aspect: gif.aspect,
                progress: self.fetching.get(&gif.id).copied().unwrap_or(-1.0),
            })
            .collect()
    }

    /// The shelf's state for the page: 0 idle, 1 loading, 2 listed, 3
    /// offline, 4 no key.
    pub fn state(&self) -> i32 {
        match self.shelf {
            Shelf::Idle => 0,
            Shelf::Loading => 1,
            Shelf::Ready => 2,
            Shelf::Offline => 3,
            Shelf::Unconfigured => 4,
        }
    }

    /// Whether there is a page after the last.
    pub fn more(&self) -> bool {
        self.more
    }
}
