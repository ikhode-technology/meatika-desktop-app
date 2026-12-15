// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! GIFs from Klipy, as the website's GIF panel finds them: what is
//! trending, or what a search finds, a page at a time. A GIF is shown by
//! its still JPEG and downloaded as the real animated `.gif` when it is
//! placed.
//!
//! Klipy's app key goes in the address of every request; it is a public,
//! rate-limited client key, the same the website ships in its pages. It is
//! read from `MEATIKA_KLIPY_APP_KEY` (or the website's
//! `NEXT_PUBLIC_KLIPY_APP_KEY`) at run time, else at build time; without
//! one, the GIF shelf says so and asks nothing.

use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use meatika_core::Halt;
use serde::Deserialize;

use crate::AppDirs;
use crate::net::Trust;

const BASE: &str = "https://api.klipy.com";
const CONNECT: Duration = Duration::from_secs(10);
const READ: Duration = Duration::from_secs(30);
/// GIFs on a page.
pub const PAGE: u32 = 24;
/// The most bytes a thumbnail may be.
const THUMB_LIMIT: u64 = 2 * 1024 * 1024;

/// One GIF.
#[derive(Clone, Debug, PartialEq)]
pub struct Gif {
    /// Klipy's id.
    pub id: u64,
    /// Its title, for the card's tooltip and the clip's name.
    pub title: String,
    /// A still of it, small: a JPEG.
    pub thumb: String,
    /// The animated GIF, at a size a video can use.
    pub gif: String,
    /// The GIF's size, for the bar.
    pub bytes: u64,
    /// Its shape, width over height.
    pub aspect: f32,
}

/// The key, when there is one.
pub fn key() -> Option<String> {
    let runtime = ["MEATIKA_KLIPY_APP_KEY", "NEXT_PUBLIC_KLIPY_APP_KEY"]
        .iter()
        .find_map(|name| std::env::var(name).ok());
    let built = option_env!("MEATIKA_KLIPY_APP_KEY")
        .or(option_env!("NEXT_PUBLIC_KLIPY_APP_KEY"))
        .map(str::to_owned);
    runtime
        .or(built)
        .map(|key| key.trim().to_owned())
        // A key goes in a path: anything but its letters and digits is
        // refused rather than sent.
        .filter(|key| !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Whether the GIF shelf can ask Klipy anything.
pub fn configured() -> bool {
    key().is_some()
}

/// This install's id for Klipy's "recently used": random, kept, and tied
/// to nobody.
fn customer(dirs: &AppDirs) -> String {
    let file = dirs.data.join("klipy-customer");
    if let Ok(kept) = std::fs::read_to_string(&file)
        && kept.trim().len() == 32
    {
        return kept.trim().to_owned();
    }
    let mut bytes = [0u8; 16];
    let made = if getrandom::fill(&mut bytes).is_ok() {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    } else {
        format!("{:032x}", std::process::id())
    };
    let _ = std::fs::create_dir_all(&dirs.data);
    let _ = std::fs::write(&file, &made);
    made
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    result: bool,
    data: Option<Page>,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    data: Vec<Item>,
    #[serde(default)]
    has_next: bool,
}

#[derive(Deserialize)]
struct Item {
    id: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    file: Sizes,
}

#[derive(Deserialize, Default)]
struct Sizes {
    hd: Option<Formats>,
    md: Option<Formats>,
    sm: Option<Formats>,
    xs: Option<Formats>,
}

#[derive(Deserialize, Default)]
struct Formats {
    gif: Option<Variant>,
    jpg: Option<Variant>,
}

#[derive(Deserialize, Clone)]
struct Variant {
    url: String,
    #[serde(default)]
    width: f32,
    #[serde(default)]
    height: f32,
    #[serde(default)]
    size: u64,
}

impl Item {
    fn gif(self) -> Option<Gif> {
        let Sizes { hd, md, sm, xs } = self.file;
        let sizes = [md, sm, hd, xs];
        let animated = sizes
            .iter()
            .flatten()
            .find_map(|formats| formats.gif.clone())?;
        // The still: small first, as a card is small.
        let still = [&sizes[1], &sizes[3], &sizes[0], &sizes[2]]
            .into_iter()
            .flatten()
            .find_map(|formats| formats.jpg.clone())?;
        let secure = |url: &str| url.starts_with("https://");
        if !secure(&animated.url) || !secure(&still.url) {
            return None;
        }
        Some(Gif {
            id: self.id,
            title: self.title.trim().to_owned(),
            aspect: if animated.height > 0.0 {
                (animated.width / animated.height).clamp(0.2, 5.0)
            } else {
                1.0
            },
            bytes: animated.size,
            thumb: still.url,
            gif: animated.url,
        })
    }
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// One page of GIFs: those `query` finds, or, with none, what is trending.
/// Pages count from 1. The GIFs, and whether there is a page after.
/// Blocks: a worker's.
pub fn page(dirs: &AppDirs, query: &str, page: u32) -> Result<(Vec<Gif>, bool), String> {
    let key = key().ok_or("no Klipy key is configured")?;
    let base = std::env::var("MEATIKA_KLIPY_BASE_URL").unwrap_or_else(|_| BASE.to_owned());
    let query = query.trim();
    let mut url = format!(
        "{base}/api/v1/{key}/gifs/{}?page={}&per_page={PAGE}&customer_id={}&locale=en_US",
        if query.is_empty() {
            "trending"
        } else {
            "search"
        },
        page.max(1),
        customer(dirs),
    );
    if !query.is_empty() {
        url.push_str(&format!("&q={}", encode(query)));
    }
    let response = crate::net::get(&url, CONNECT, READ, Trust::System, &|request| {
        request.set("Accept", "application/json")
    })
    // Never the address: it holds the key.
    .map_err(|failure| format!("Klipy did not answer: {}", failure.cause.describe()))?;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(8 * 1024 * 1024)
        .read_to_end(&mut body)
        .map_err(|error| format!("Klipy's answer broke off: {error}"))?;
    let answer: Answer = serde_json::from_slice(&body)
        .map_err(|error| format!("Klipy's answer is not readable: {error}"))?;
    let data = answer
        .data
        .filter(|_| answer.result)
        .ok_or("Klipy said no")?;
    Ok((
        data.data.into_iter().filter_map(Item::gif).collect(),
        data.has_next,
    ))
}

/// A GIF's still, as bytes. Blocks: a worker's.
pub fn thumbnail(gif: &Gif) -> Result<Vec<u8>, String> {
    let response = crate::net::get(&gif.thumb, CONNECT, READ, Trust::System, &|request| request)
        .map_err(|failure| format!("the still did not come: {}", failure.cause.describe()))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(THUMB_LIMIT)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("the still broke off: {error}"))?;
    Ok(bytes)
}

/// Where downloaded GIFs are kept: `<data>/gifs/`.
pub fn cache_dir(dirs: &AppDirs) -> PathBuf {
    dirs.data.join("gifs")
}

/// Downloads `gif` into the cache, unless it is there; where it is.
/// Blocks: a worker's.
pub fn fetch(
    dirs: &AppDirs,
    gif: &Gif,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, Halt> {
    let dir = cache_dir(dirs);
    let target = dir.join(format!("klipy-{}.gif", gif.id));
    if target.is_file() {
        return Ok(target);
    }
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let partial = target.with_extension("partial");
    crate::models::download(&gif.gif, &partial, gif.bytes, cancel, progress)?;
    std::fs::rename(&partial, &target)
        .map_err(|error| format!("could not keep {}: {error}", target.display()))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gif_takes_a_small_still_and_a_middling_animation() {
        let item: Item = serde_json::from_str(
            r#"{"id":5,"title":" Wave ","file":{
                "hd":{"gif":{"url":"https://k/hd.gif","width":400,"height":200,"size":9},"jpg":{"url":"https://k/hd.jpg"}},
                "md":{"gif":{"url":"https://k/md.gif","width":300,"height":150,"size":7}},
                "sm":{"jpg":{"url":"https://k/sm.jpg"}}
            }}"#,
        )
        .unwrap();
        let gif = item.gif().expect("a gif");
        assert_eq!(gif.gif, "https://k/md.gif");
        assert_eq!(gif.thumb, "https://k/sm.jpg");
        assert_eq!(gif.title, "Wave");
        assert!((gif.aspect - 2.0).abs() < 1e-6);
        assert_eq!(gif.bytes, 7);
    }

    #[test]
    fn a_gif_over_plain_http_is_left_out() {
        let item: Item = serde_json::from_str(
            r#"{"id":5,"file":{"md":{"gif":{"url":"http://k/md.gif"},"jpg":{"url":"https://k/a.jpg"}}}}"#,
        )
        .unwrap();
        assert!(item.gif().is_none());
    }

    #[test]
    fn a_search_is_spelled_for_an_address() {
        assert_eq!(encode("happy cat & dog"), "happy%20cat%20%26%20dog");
        assert_eq!(encode("សួស្តី").len(), 18 * 3);
    }

    /// Klipy itself: run by hand, with the network and a key.
    #[test]
    #[ignore = "asks the real Klipy with a key"]
    fn klipy_lists_trending_and_a_gif_comes_down() {
        let root = std::env::temp_dir().join(format!("meatika-gifs-{}", std::process::id()));
        let dirs = AppDirs::under(&root);
        let (found, more) = page(&dirs, "", 1).expect("trending");
        assert!(!found.is_empty() && more);
        let (searched, _) = page(&dirs, "happy cat", 1).expect("a search");
        assert!(!searched.is_empty());
        let still = thumbnail(&found[0]).expect("a still");
        assert_eq!(&still[..2], &[0xff, 0xd8], "a JPEG");
        let file = fetch(&dirs, &found[0], &AtomicBool::new(false), &mut |_, _| {}).expect("a gif");
        assert_eq!(&std::fs::read(&file).unwrap()[..3], b"GIF");
        let _ = std::fs::remove_dir_all(&root);
    }
}
