// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The Meatika account's voices: the website's text to speech, Khmer and
//! English, read on Meatika's servers and paid for in the account's
//! tokens. Nothing to download; signing in is what installs it.
//!
//! The API names a voice by a string. The voice picker, the settings and
//! a project's saved choice name one by a number, so each is given a
//! number made from its string: the same voice has the same number on
//! every launch and every machine, and no number of the built-in voices
//! (all under 10 000) can be one.
//!
//! The list is the API's and the account's own (its custom voices with
//! the built-in ones), so it is asked for on a thread of its own when the
//! account changes or the voice sheet opens ([`refresh`]), and kept, here
//! and in a file, for the window to read without waiting ([`voices`]).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use meatika_core::Halt;
use meatika_host::AppDirs;
use meatika_host::cloud::{Api, Failure, Part};
use serde::{Deserialize, Serialize};

use crate::JobStage;

/// The cloud voices' model id.
pub const ID: &str = "meatika-cloud";

/// The lowest number a cloud voice is given.
const BASE: i32 = 0x4000_0000;

/// How long a read may take, queue included, before it is given up on.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// How often a read's job is asked after.
const POLL: Duration = Duration::from_secs(2);

/// One voice of the account's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudVoice {
    /// The number the picker knows it by.
    pub number: i32,
    /// The API's name for it, what a read sends.
    pub key: String,
    /// Its name, as the account shows it.
    pub name: String,
    /// One of the account's own, rather than one everybody has.
    pub custom: bool,
    /// Its picture's address, when it has one.
    pub picture: Option<String>,
    /// That picture on this machine, once it has been fetched.
    #[serde(default)]
    pub avatar: Option<String>,
    /// The address of a recording it is heard in, when it has one.
    #[serde(default)]
    pub preview: Option<String>,
}

/// The list last heard, and whether it has been read from its file yet.
static KEPT: Mutex<Option<Vec<CloudVoice>>> = Mutex::new(None);

/// The number a voice the API calls `key` is given: FNV-1a, folded into
/// the cloud's range.
pub fn number(key: &str) -> i32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in key.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    BASE + (hash & 0x3fff_ffff) as i32
}

/// Whether `voice` is a number in the cloud's range.
pub fn is_cloud(voice: i32) -> bool {
    voice >= BASE
}

fn file(dirs: &AppDirs) -> PathBuf {
    dirs.data.join("cloud-voices.json")
}

/// The voices last heard: from memory, or from the file the last launch
/// kept. Empty when nobody has signed in.
pub fn voices(dirs: &AppDirs) -> Vec<CloudVoice> {
    let mut kept = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    kept.get_or_insert_with(|| {
        std::fs::read(file(dirs))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    })
    .clone()
}

/// The voice numbered `voice`, among those last heard.
pub fn voice(dirs: &AppDirs, voice: i32) -> Option<CloudVoice> {
    voices(dirs).into_iter().find(|kept| kept.number == voice)
}

fn keep(dirs: &AppDirs, list: Vec<CloudVoice>) {
    if let Ok(bytes) = serde_json::to_vec_pretty(&list) {
        let _ = std::fs::create_dir_all(&dirs.data);
        let _ = std::fs::write(file(dirs), bytes);
    }
    *KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(list);
}

/// Forgets the account's voices: on signing out.
pub fn forget(dirs: &AppDirs) {
    let _ = std::fs::remove_file(file(dirs));
    *KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Vec::new());
}

/// Whether the cloud voices can read: someone is signed in.
pub fn available(dirs: &AppDirs) -> bool {
    Api::new(dirs).signed_in()
}

/// The API's list, as it answers `GET /tts/voices`.
#[derive(Deserialize)]
struct Listed {
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    source: String,
    thumbnail: Option<String>,
    preview_url: Option<String>,
    audio_url: Option<String>,
}

/// Reads the voices from an API answer.
fn read_list(api: &Api, body: &str) -> Result<Vec<CloudVoice>, Failure> {
    let listed: Listed = serde_json::from_str(body).map_err(|error| {
        Failure::Unreached(format!("the voice list could not be read: {error}"))
    })?;
    Ok(listed
        .items
        .into_iter()
        .filter(|item| !item.id.trim().is_empty())
        .map(|item| CloudVoice {
            number: number(&item.id),
            name: if item.name.trim().is_empty() {
                item.id.clone()
            } else {
                item.name.trim().to_owned()
            },
            custom: item.source == "user",
            picture: item
                .thumbnail
                .filter(|picture| !picture.is_empty())
                .map(|picture| api.url(&picture)),
            avatar: None,
            preview: item
                .preview_url
                .filter(|address| !address.is_empty())
                .or(item.audio_url.filter(|address| !address.is_empty()))
                .map(|address| api.url(&address)),
            key: item.id,
        })
        .collect())
}

/// Asks the API for the account's voices and keeps them. Signed out, the
/// list is emptied. Blocks: run it on a thread of its own.
pub fn refresh(dirs: &AppDirs) -> Result<usize, Failure> {
    let api = Api::new(dirs);
    if !api.signed_in() {
        forget(dirs);
        return Err(Failure::SignedOut);
    }
    let mut list = match api
        .get("/tts/voices")
        .and_then(|body| read_list(&api, &body))
    {
        Ok(list) => list,
        Err(Failure::SignedOut) => {
            forget(dirs);
            return Err(Failure::SignedOut);
        }
        Err(other) => return Err(other),
    };
    let count = list.len();
    let before = voices(dirs);
    for voice in &mut list {
        voice.avatar = before
            .iter()
            .find(|was| was.key == voice.key && was.picture == voice.picture)
            .and_then(|was| was.avatar.clone())
            .filter(|file| Path::new(file).is_file());
    }
    // The names first, then the pictures: a slow picture holds up no list.
    keep(dirs, list.clone());
    let folder = dirs.data.join("cloud-voices");
    let mut fetched = false;
    for voice in &mut list {
        let (None, Some(address)) = (&voice.avatar, &voice.picture) else {
            continue;
        };
        voice.avatar = picture(&api, &folder, address);
        fetched |= voice.avatar.is_some();
    }
    if fetched {
        keep(dirs, list);
    }
    Ok(count)
}

/// Fetches a voice's picture into `folder`; where it is, or none when it
/// did not come or is not a picture that can be shown.
fn picture(api: &Api, folder: &Path, address: &str) -> Option<String> {
    std::fs::create_dir_all(folder).ok()?;
    let stem = folder.join(format!("{:08x}", number(address)));
    let kind = match api.download(address, &stem) {
        Ok(kind) => kind,
        Err(why) => {
            log::info!("tts: a voice's picture was not fetched: {why}");
            return None;
        }
    };
    // By what it is before what it is called: it is read by its ending,
    // and a server names a picture by the file it was sent as.
    let ending = match std::fs::read(&stem).ok()?.as_slice() {
        [0xff, 0xd8, ..] => "jpg",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => {
            log::info!("tts: a voice's picture is of a kind not shown: {kind:?}");
            let _ = std::fs::remove_file(&stem);
            return None;
        }
    };
    let file = stem.with_extension(ending);
    std::fs::rename(&stem, &file).ok()?;
    Some(file.to_string_lossy().into_owned())
}

/// The recording voice `voice` is heard in, fetched once and kept.
/// Blocks: run it on a thread of its own.
pub fn preview(dirs: &AppDirs, voice: i32) -> Result<PathBuf, Failure> {
    let missing = || Failure::Unreached("that voice has nothing to listen to".to_owned());
    let address = self::voice(dirs, voice)
        .and_then(|voice| voice.preview)
        .ok_or_else(missing)?;
    let folder = dirs.data.join("cloud-voices");
    std::fs::create_dir_all(&folder)
        .map_err(|error| Failure::Unreached(format!("{}: {error}", folder.display())))?;
    let stem = folder.join(format!("heard-{:08x}", number(&address)));
    for ending in ["mp3", "wav", "ogg", "flac", "m4a"] {
        let kept = stem.with_extension(ending);
        if kept.is_file() {
            return Ok(kept);
        }
    }
    let fetched = stem.with_extension("download");
    let kind = Api::new(dirs).download(&address, &fetched)?;
    let file = stem.with_extension(extension(kind.as_deref(), &address));
    std::fs::rename(&fetched, &file)
        .map_err(|error| Failure::Unreached(format!("{}: {error}", file.display())))?;
    Ok(file)
}

/// A picture to send, as a part of a form.
fn picture_bytes(path: &Path) -> Result<Vec<u8>, Failure> {
    std::fs::read(path)
        .map_err(|error| Failure::Unreached(format!("could not read {}: {error}", path.display())))
}

/// Clones a voice onto the account from a recording, as the website does,
/// and hears the list again. The new voice's number. Blocks.
pub fn create(
    dirs: &AppDirs,
    name: &str,
    recording: &Path,
    picture: Option<&Path>,
) -> Result<i32, Failure> {
    #[derive(Deserialize)]
    struct Made {
        id: String,
    }
    let api = Api::new(dirs);
    let sound = picture_bytes(recording)?;
    let image = picture
        .map(|path| Ok::<_, Failure>((path, picture_bytes(path)?)))
        .transpose()?;
    let sent = picture.map(picture_name).unwrap_or_default();
    let mut parts = vec![
        Part::Text("name", name),
        Part::File("reference_audio", "voice.wav", "audio/wav", &sound),
    ];
    if let Some((path, bytes)) = &image {
        parts.push(Part::File(
            "thumbnail",
            &sent,
            meatika_host::voices::picture_kind(path),
            bytes,
        ));
    }
    // Without the slash the website's page asks with: that one is for the
    // website's own proxy, which takes it off.
    let made: Made = serde_json::from_str(&api.post_multipart("/tts/voices/custom", &parts)?)
        .map_err(|error| {
            log::warn!("tts: the account's answer about a new voice was not read: {error}");
            Failure::Unreached("Meatika did not say whether the voice was made".to_owned())
        })?;
    // The voice is made: a list that does not come now comes later, and
    // is no reason to have it made twice.
    if let Err(why) = refresh(dirs) {
        log::info!("tts: a new voice was made and the list not heard: {why}");
    }
    if let Some(picture) = picture {
        wear(dirs, &made.id, picture);
    }
    Ok(number(&made.id))
}

/// A picture's name as it is sent: with the ending the API keeps it by.
fn picture_name(path: &Path) -> String {
    let ending = path
        .extension()
        .and_then(|ending| ending.to_str())
        .map_or_else(|| "png".to_owned(), str::to_ascii_lowercase);
    format!("picture.{ending}")
}

/// Shows voice `key` in `picture` from now on, from a copy kept here: the
/// one just given it, which the API may name by the address of the one
/// before, or not serve yet. Under a name of its own each time, since the
/// window keeps a picture it has read by its file's.
fn wear(dirs: &AppDirs, key: &str, picture: &Path) {
    let folder = dirs.data.join("cloud-voices");
    let stem = format!("worn-{:08x}-", number(key));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let file = folder.join(format!("{stem}{stamp}-{}", picture_name(picture)));
    if let Err(why) =
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::copy(picture, &file).map(|_| ()))
    {
        log::info!("tts: a voice's picture was not kept: {why}");
        return;
    }
    let mut list = voices(dirs);
    if let Some(voice) = list.iter_mut().find(|voice| voice.key == key) {
        voice.avatar = Some(file.to_string_lossy().into_owned());
        keep(dirs, list);
    }
    for old in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        if old.path() != file && old.file_name().to_string_lossy().starts_with(&stem) {
            let _ = std::fs::remove_file(old.path());
        }
    }
}

/// Gives one of the account's own voices another name, another picture,
/// or both, and hears the list again. Blocks.
pub fn change(
    dirs: &AppDirs,
    key: &str,
    name: Option<&str>,
    picture: Option<&Path>,
) -> Result<(), Failure> {
    let image = picture
        .map(|path| Ok::<_, Failure>((path, picture_bytes(path)?)))
        .transpose()?;
    let sent = picture.map(picture_name).unwrap_or_default();
    let mut parts = Vec::new();
    if let Some(name) = name {
        parts.push(Part::Text("name", name));
    }
    if let Some((path, bytes)) = &image {
        parts.push(Part::File(
            "thumbnail",
            &sent,
            meatika_host::voices::picture_kind(path),
            bytes,
        ));
    }
    Api::new(dirs).patch_multipart(
        &format!("/tts/voices/custom/{}", meatika_host::account::encode(key)),
        &parts,
    )?;
    refresh(dirs)?;
    if let Some(picture) = picture {
        wear(dirs, key, picture);
    }
    Ok(())
}

/// Takes one of the account's own voices off it, and hears the list
/// again. Blocks.
pub fn remove(dirs: &AppDirs, key: &str) -> Result<(), Failure> {
    Api::new(dirs).delete(&format!(
        "/tts/voices/custom/{}",
        meatika_host::account::encode(key)
    ))?;
    refresh(dirs).map(|_| ())
}

/// A read's job, as the API answers it.
#[derive(Deserialize, Debug)]
struct Job {
    job_id: String,
    #[serde(default)]
    status: String,
    download_url: Option<String>,
    #[serde(default)]
    error: Option<serde_json::Value>,
    #[serde(default)]
    message: Option<serde_json::Value>,
}

impl Job {
    /// Why it failed, in the API's words when it gave some.
    fn why(&self) -> String {
        [&self.error, &self.message]
            .into_iter()
            .flatten()
            .find_map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| value["message"].as_str().map(str::to_owned))
            })
            .unwrap_or_else(|| "the voice could not be read".to_owned())
    }
}

fn job(body: &str) -> Result<Job, Failure> {
    serde_json::from_str(body)
        .map_err(|error| Failure::Unreached(format!("the job could not be read: {error}")))
}

/// Reads `text` in voice `voice` into a file beside `stem` (its extension
/// the audio's own), and says how long it is. `cancel` is looked at
/// between questions to the API; `progress` hears the queue as work that
/// has not started and the read as work under way.
pub fn speak(
    dirs: &AppDirs,
    voice: i32,
    text: &str,
    stem: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &mut dyn FnMut(JobStage),
) -> Result<(PathBuf, f64), Halt> {
    use std::sync::atomic::Ordering;
    let api = Api::new(dirs);
    if !api.signed_in() {
        return Err(Halt::Failed(
            "sign in to Meatika to read with its voices".to_owned(),
        ));
    }
    let chosen = self::voice(dirs, voice)
        .ok_or_else(|| Halt::Failed("that voice is no longer on the account".to_owned()))?;
    progress(JobStage::Working {
        done: 0.0,
        next: 0.1,
    });
    let mut job = job(&api.post_form(
        "/tts/proxy",
        &[
            ("text", text),
            ("voice_model", &chosen.key),
            ("cfg_value", "2"),
            ("inference_timesteps", "10"),
        ],
    )?)?;
    let started = Instant::now();
    let mut done = 0.1_f32;
    while job.status != "completed" {
        if job.status == "failed" {
            return Err(Halt::Failed(job.why()));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Halt::Cancelled);
        }
        if started.elapsed() > PATIENCE {
            return Err(Halt::Failed("the voice took too long to read".to_owned()));
        }
        // The queue says nothing of how far a read has got: the bar creeps
        // towards nine tenths and never claims the end.
        done += (0.9 - done) * 0.08;
        progress(JobStage::Working {
            done,
            next: (done + 0.05).min(0.9),
        });
        let waited = Instant::now();
        while waited.elapsed() < POLL {
            if cancel.load(Ordering::Relaxed) {
                return Err(Halt::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let path = format!("/tts/jobs/{}", account_path(&job.job_id));
        job = match api.get(&path).and_then(|body| self::job(&body)) {
            Ok(next) => next,
            // A poll that does not come back has not ended the read: it
            // goes on at the API whatever happens to one question.
            Err(Failure::Unreached(why)) => {
                log::info!("tts: no answer about the read, asking again: {why}");
                continue;
            }
            Err(other) => return Err(other.into()),
        };
    }
    progress(JobStage::Working {
        done: 0.9,
        next: 1.0,
    });
    let source = job
        .download_url
        .clone()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| format!("/tts/jobs/{}/download", account_path(&job.job_id)));
    let fetched = stem.with_extension("download");
    let kind = api.download(&source, &fetched)?;
    let file = stem.with_extension(extension(kind.as_deref(), &source));
    std::fs::rename(&fetched, &file)
        .map_err(|error| Halt::Failed(format!("{}: {error}", file.display())))?;
    let duration = meatika_media::probe(&file)
        .map_err(|error| Halt::Failed(format!("the voice's audio could not be read: {error}")))?
        .duration
        .map_or(0.0, |duration| duration.as_f64());
    log::info!(
        "tts: the account's voice {} read {} characters in {:.1}s",
        chosen.key,
        text.chars().count(),
        started.elapsed().as_secs_f32()
    );
    Ok((file, duration))
}

/// A job id as a path segment: anything but its letters, digits and
/// dashes is refused rather than sent.
fn account_path(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect()
}

/// The extension a download is kept under: by its type, then by its
/// address, then WAV.
fn extension(kind: Option<&str>, source: &str) -> &'static str {
    match kind {
        Some("audio/mpeg" | "audio/mp3") => return "mp3",
        Some("audio/wav" | "audio/x-wav" | "audio/wave") => return "wav",
        Some("audio/ogg") => return "ogg",
        Some("audio/flac" | "audio/x-flac") => return "flac",
        Some("audio/mp4" | "audio/aac" | "audio/x-m4a") => return "m4a",
        _ => {}
    }
    let path = source.split(['?', '#']).next().unwrap_or(source);
    for known in ["mp3", "wav", "ogg", "flac", "m4a"] {
        if path.to_ascii_lowercase().ends_with(&format!(".{known}")) {
            return known;
        }
    }
    "wav"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_keeps_its_number_and_never_takes_a_built_in_one() {
        assert_eq!(number("km-sreypov"), number("km-sreypov"));
        assert_ne!(number("km-sreypov"), number("km-dara"));
        for key in ["", "a", "km-sreypov", "user-123", "ស្រីពៅ"] {
            assert!(is_cloud(number(key)), "{key}");
            assert!(number(key) > 10_000);
        }
        assert!(!is_cloud(2000) && !is_cloud(4009) && !is_cloud(3000));
    }

    #[test]
    fn the_voice_list_is_read_with_names_and_pictures_on_the_api() {
        let api = Api::at(meatika_host::account::Hub::at("http://api.test"), None);
        let list = read_list(
            &api,
            r#"{"total":3,"custom_voice_slots":2,"items":[
                {"id":"km-sreypov","source":"built_in","name":"Sreypov","thumbnail":"/static/s.png"},
                {"id":"u-7","source":"user","name":"  ","thumbnail":null},
                {"id":"","source":"built_in","name":"broken"}
            ]}"#,
        )
        .expect("read");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Sreypov");
        assert!(!list[0].custom);
        assert_eq!(
            list[0].picture.as_deref(),
            Some("http://api.test/static/s.png")
        );
        assert_eq!(list[1].name, "u-7");
        assert!(list[1].custom);
        assert_eq!(list[1].number, number("u-7"));
    }

    #[test]
    fn a_voice_wears_the_picture_just_given_it() {
        let folder = std::env::temp_dir().join(format!("meatika-worn-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let dirs = AppDirs {
            data: folder.clone(),
            config: folder.clone(),
        };
        let given = folder.join("Face.JPG");
        std::fs::write(&given, b"one").expect("a picture");
        assert_eq!(picture_name(&given), "picture.jpg");
        assert_eq!(picture_name(Path::new("face")), "picture.png");
        keep(
            &dirs,
            vec![CloudVoice {
                number: number("u-7"),
                key: "u-7".to_owned(),
                name: "Mine".to_owned(),
                custom: true,
                picture: Some("http://api.test/s.png".to_owned()),
                avatar: None,
                preview: None,
            }],
        );
        let worn = || voices(&dirs)[0].avatar.clone().expect("a picture");
        wear(&dirs, "u-7", &given);
        let first = worn();
        assert_eq!(std::fs::read(&first).expect("kept"), b"one");
        std::thread::sleep(Duration::from_millis(3));
        std::fs::write(&given, b"two").expect("a picture");
        wear(&dirs, "u-7", &given);
        assert_ne!(worn(), first);
        assert_eq!(std::fs::read(worn()).expect("kept"), b"two");
        assert!(!Path::new(&first).exists());
        forget(&dirs);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_download_is_named_by_its_type_then_its_address() {
        assert_eq!(extension(Some("audio/mpeg"), "/x"), "mp3");
        assert_eq!(extension(None, "https://cdn/a/b.MP3?sig=1"), "mp3");
        assert_eq!(extension(Some("application/octet-stream"), "/x"), "wav");
    }

    #[test]
    fn a_job_id_cannot_walk_out_of_its_path() {
        assert_eq!(account_path("ab-12_c"), "ab-12_c");
        assert_eq!(account_path("../../admin?x=1"), "adminx1");
    }

    #[test]
    fn a_failed_job_says_why_in_the_apis_words() {
        let failed = job(r#"{"job_id":"1","status":"failed","error":{"message":"Text too long"}}"#)
            .expect("read");
        assert_eq!(failed.why(), "Text too long");
        let bare = job(r#"{"job_id":"1","status":"failed"}"#).expect("read");
        assert_eq!(bare.why(), "the voice could not be read");
    }
}
