// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The speech sheet: a title's words, or any words, read aloud.
//!
//! It opens on the selected title's words when a title is selected, else
//! on a blank script to be read at the playhead. The voice is the one
//! chosen last time. The synthesiser runs on a worker and reports as
//! [`SpeechMsg::Progress`], ending as [`SpeechMsg::Finished`] with the
//! written file, which lands in the bin and on the timeline.
//!
//! The model comes first and decides the rest: which voices are offered,
//! and which dials. Chatterbox, on the desktop, reads in a recording at its
//! own pace and knows the expression tags; it can read in a sample voice
//! instead of its stock one: a recording from the bin, chosen by its
//! waveform, from a point in it of the sheet's choosing. The phone's own
//! voice, on Android, reads at a speed of your choosing. The sheet shows
//! each model its own controls rather than the few every model shares.

use std::path::PathBuf;
use std::sync::Arc;

use meatika_core::Halt;
use meatika_doc::commands::{Command, ItemPatch};
use meatika_doc::model::{ItemId, Media, MediaId, MediaOrigin};
use meatika_host::media::{self, MediaSummary};
use meatika_host::record::{self, Microphone};
use meatika_host::voices::{self, Heard, SavedVoice};

use crate::doc_view::{self, Kind};
use meatika_speech::JobStage;
use meatika_speech::tts::{
    CHATTERBOX_CLONE, Family, Reference, VoiceInfo, family_of, is_clone, voice_family,
};
use slint::{ComponentHandle, SharedString};

use crate::format::{WAVE_FLOOR, wave_path};
use crate::host::{on_ui_in_project, spawn_long_in_project};
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::captions::CHARS_PER_SECOND;
use crate::panes::pace::{Pace, Stage, Timings};
use crate::panes::settings::{ModelState, installed};
use crate::studio::Studio;
use crate::ui::{NewVoiceData, PaneKind, SpeechSheetData};

/// The default Chatterbox voice: Elizabeth, the first recording Meatika
/// carries.
const DEFAULT_CHATTERBOX_VOICE: i32 = 2000;
/// The phone's voice: whichever its engine is set to.
const DEFAULT_SYSTEM_VOICE: i32 = 3000;
/// The many-voices model's: Heart, American, the voice its card grades
/// best.
const DEFAULT_KOKORO_VOICE: i32 = 3;

/// The quick voice's first voice: Elizabeth, in English. In another
/// language the list starts on her there.
const DEFAULT_POCKET_VOICE: i32 = 4000;
/// The speeds a voice can be asked for, as the rate multiplier the sheet's
/// slider runs over; 1 is the voice's own.
const SPEEDS: (f32, f32) = (0.5, 2.0);

/// A style a voice can be read in: a few of the audio effects Meatika ships,
/// laid on the speech clip once it lands, where they stay as ordinary
/// effects to change or take off. Original looks of the effects alone -
/// no one's voice, no character's name. The Audio page's card carries
/// its row; `name` names it in the interface's language, through a
/// literal `t` so scripts/locales.py finds the key.
pub struct VoiceStyle {
    pub name: fn() -> String,
    pub effects: &'static [&'static str],
}

/// The Audio page's Voices › Styles shelf, in its order.
pub const STYLES: [VoiceStyle; 6] = [
    VoiceStyle {
        name: || t("voices.styleChipmunk"),
        effects: &["meatika.chipmunk"],
    },
    VoiceStyle {
        name: || t("voices.styleRobot"),
        effects: &["meatika.robot"],
    },
    VoiceStyle {
        name: || t("voices.styleTelephone"),
        effects: &["meatika.telephone"],
    },
    VoiceStyle {
        name: || t("voices.styleMegaphone"),
        effects: &["meatika.megaphone"],
    },
    VoiceStyle {
        name: || t("voices.styleRadio"),
        effects: &["meatika.radio"],
    },
    VoiceStyle {
        name: || t("voices.styleGiant"),
        effects: &["meatika.deep", "meatika.hall"],
    },
];

/// What the Audio page's Voices shelf opens the sheet on.
#[derive(Clone, Debug)]
pub enum VoiceChoice {
    /// A voice a model names, by its id.
    Builtin(i32),
    /// A saved clone, by its id.
    Saved(String),
    /// A style, by its row of [`STYLES`].
    Style(usize),
}

/// How long a recording runs, in seconds; nothing when its file did not say.
fn length_of(media: &Media) -> f64 {
    media.length.map_or(0.0, doc_view::len_secs)
}

/// Seconds a model takes to read one second of speech, before a read with
/// it has been timed: about what each took on a recent CPU.
fn reading_pace(family: Family) -> f32 {
    match family {
        Family::System => 0.1,
        // The queue and the network as much as the read.
        Family::Cloud => 0.5,
        Family::Kokoro => 0.3,
        Family::Chatterbox => 1.6,
        Family::Pocket => 0.3,
    }
}

/// Everything that can happen to the speech sheet.
#[derive(Clone, Debug)]
pub enum SpeechMsg {
    /// The tray's Speak tool, or the menu.
    Open,
    /// The Library's Text to speech page came up: the tool set up on what
    /// is selected, as Open does, without a pane or a sheet of its own.
    Prepare,
    /// The Audio page's Voices shelf: the sheet with that voice or style.
    OpenWith(VoiceChoice),
    /// The name a sample is to be saved under, typed.
    SaveNameEdited(String),
    /// A picture for the voice being saved, from the system's picker.
    PicturePicked(PathBuf),
    /// Keep the sample being read in as a voice of the user's own.
    SaveVoice,
    /// The save's worker is done.
    VoiceSaved(Box<Result<SavedVoice, String>>),
    /// A saved voice deleted, by its id.
    ForgetVoice(String),
    /// Add voice: the New voice sheet, with nothing in it yet.
    NewVoiceOpen,
    /// A recording picked for the New voice sheet.
    ImportVoice(PathBuf),
    /// The listen's worker is done: what it heard in that recording.
    VoiceHeard(PathBuf, Box<Result<Heard, String>>),
    /// The New voice sheet's name, and the seconds into the recording its
    /// sample starts at.
    NewVoiceNameEdited(String),
    /// The kept part's left end dragged to so many seconds in, its right
    /// end, or the whole of it by its left end: 0, 1 and 2.
    NewVoiceTrimmed(i32, f32),
    /// The stretch of a long recording on show starts here, in seconds.
    NewVoiceLooked(f32),
    /// The sheet's microphone started, and stopped: what it heard is the
    /// recording.
    NewVoiceRecord,
    NewVoiceRecorded,
    /// The sheet's recording heard, or stopped; and let go of, for another.
    NewVoiceListen,
    NewVoiceClear,
    /// One of the ready-made pictures, by its row of [`PROFILES`]; the one
    /// already chosen, or -1, takes the picture off.
    NewVoiceProfile(i32),
    /// A picture for the new voice, from the system's picker.
    NewVoicePicturePicked(PathBuf),
    /// Keep the new voice.
    NewVoiceSave,
    /// That save's worker is done.
    NewVoiceSaved(Box<Result<SavedVoice, String>>),
    /// The new voice is on the account: its number, or why not.
    CloudVoiceMade(Result<i32, String>),
    /// A row's picture pressed: its voice heard, or stopped.
    PreviewVoice(i32),
    /// The recording it is heard in is ready: its card, its name and its
    /// file, or why not.
    PreviewReady(String, Box<Result<(String, PathBuf), String>>),
    /// One of the user's own voices on the New voice sheet, to be given
    /// another name or another picture.
    EditVoice(i32),
    /// Those are on the account: the voice's name now, or why not.
    VoiceEdited(Result<String, String>),
    /// One of them deleted.
    DeleteVoice(i32),
    /// The account's side of one of those is done.
    CloudVoiceChanged(Result<(), String>),
    /// The New voice sheet put away without a save.
    NewVoiceClose,
    /// The style taken off: the speech lands plain.
    ClearStyle,
    Close,
    TextEdited(String),
    VoiceChanged(i32),
    ModelChanged(i32),
    /// A row of [`SpeechPane::languages`]: whose voices the list offers.
    LanguageChanged(i32),
    /// The rate, `0.5..=2`.
    SpeedChanged(f32),
    /// Seconds into the sample the voice is taken from.
    ReferenceStartChanged(f32),
    /// Read in a sample from the bin rather than a named voice.
    UseSampleChanged(bool),
    /// Which sample: a row of [`SpeechPane::samples`].
    SampleChanged(i32),
    /// Read the script.
    Begin,
    /// Captions of the words laid down with the speech, or not.
    CaptionedChanged(bool),
    Cancel,
    /// The synthesiser's worker reporting where it is, `0..=1`.
    Progress(JobStage),
    /// The synthesiser's worker is done: the file it wrote, probed, or
    /// why not.
    Finished(Box<Result<MediaSummary, Halt>>),
}

/// The pictures a voice can wear without one of the user's own: animals,
/// then faces, in the order `VoiceProfiles.all` shows them. Drawn by
/// scripts/voice_profiles.py.
macro_rules! profiles {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_bytes!(concat!("../../assets/voice-profiles/", $name, ".png")) as &[u8])),*]
    };
}
const PROFILES: [(&str, &[u8]); 24] = profiles![
    "cat", "dog", "panda", "fox", "bunny", "bear", "koala", "lion", "tiger", "penguin", "frog", "owl",
    "face-01", "face-02", "face-03", "face-04", "face-05", "face-06", "face-07", "face-08", "face-09",
    "face-10", "face-11", "face-12",
];

/// The least and the most the New voice sheet records, in seconds.
const TAKE_SECONDS: (f64, f64) = (3.0, 30.0);

/// The card the New voice sheet's recording is heard under.
const TAKE_CARD: &str = "new-voice";

/// The New voice sheet's picture.
#[derive(Default, Clone, PartialEq)]
enum Portrait {
    /// None: the voice wears its initial.
    #[default]
    Initial,
    /// A row of [`PROFILES`].
    Profile(usize),
    /// A file of the user's own, and the picture in it.
    Own(PathBuf, slint::Image),
    /// The one a voice being edited wears already.
    Worn(slint::Image),
}

impl Portrait {
    /// The file it is saved from; a ready-made one is written into
    /// `folder` first.
    fn file(&self, folder: &std::path::Path) -> Result<Option<PathBuf>, String> {
        match self {
            Portrait::Initial | Portrait::Worn(_) => Ok(None),
            Portrait::Own(path, _) => Ok(Some(path.clone())),
            Portrait::Profile(row) => {
                let Some((name, bytes)) = PROFILES.get(*row) else {
                    return Ok(None);
                };
                let path = folder.join(format!("{name}.png"));
                std::fs::create_dir_all(folder)
                    .and_then(|()| std::fs::write(&path, bytes))
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                Ok(Some(path))
            }
        }
    }
}

/// Where the New voice sheet's microphone is.
#[derive(Default)]
enum Take {
    #[default]
    Off,
    /// Being opened.
    Opening,
    /// Recording, with what feeds the meter.
    On(Microphone, #[allow(dead_code)] slint::Timer),
}

/// The least of a recording the New voice sheet's handles leave, in
/// seconds; the most is what is kept, [`voices::SAMPLE_SECONDS`].
const PART_LEAST: f64 = 3.0;

/// The most of a recording its strip shows at once: enough of it for the
/// handles to be told apart and aimed.
const STRIP_SECONDS: f64 = 36.0;

/// The strip's bars.
const STRIP_BARS: usize = 120;

/// The part kept of a recording `duration` long, after one of its ends was
/// dragged to `at`: the left for `which` 0, the right for 1, and for 2 the
/// whole of it moved. An end that would leave more than can be kept brings
/// the other along; one that would leave too little stops.
fn trimmed(which: i32, at: f64, part: (f64, f64), duration: f64) -> (f64, f64) {
    if !at.is_finite() {
        return part;
    }
    let least = PART_LEAST.min(duration);
    let (start, end) = part;
    match which {
        0 => {
            let start = at.clamp(0.0, (end - least).max(0.0));
            (start, end.min(start + voices::SAMPLE_SECONDS))
        }
        1 => {
            let end = at.clamp((start + least).min(duration), duration);
            (start.max(end - voices::SAMPLE_SECONDS), end)
        }
        _ => {
            let length = end - start;
            let start = at.clamp(0.0, (duration - length).max(0.0));
            (start, start + length)
        }
    }
}

/// A voice of the user's own on the New voice sheet.
enum Edited {
    /// Kept on this machine.
    Saved(SavedVoice),
    /// On the account.
    Cloud(meatika_speech::cloud::CloudVoice),
}

impl Edited {
    fn name(&self) -> &str {
        match self {
            Edited::Saved(voice) => &voice.name,
            Edited::Cloud(voice) => &voice.name,
        }
    }
}

/// The New voice sheet: a recording from the system's files or straight
/// from the microphone, to be kept as a voice under a name, with a picture
/// when given one (#518). Once the recording has been listened to it is on
/// the stretch most given to speech; see `voices::listen`.
#[derive(Default)]
pub struct NewVoice {
    pub open: bool,
    /// Counts sheets, so a microphone that opens after its sheet is gone
    /// is closed again.
    token: u32,
    /// The recording, once there is one.
    source: Option<PathBuf>,
    /// It was recorded here, and goes with the sheet.
    recorded: bool,
    take: Take,
    /// What went wrong last, or empty.
    message: String,
    name: String,
    picture: Portrait,
    /// The recording's length, once it has been listened to; zero before.
    duration: f64,
    /// The part kept, in seconds into the recording: where listening to it
    /// put it, until its handles are dragged.
    part: (f64, f64),
    /// Where the stretch on show starts.
    look: f64,
    /// How loud the recording is all along; see [`Heard::levels`].
    levels: Vec<f32>,
    /// The voice being edited, rather than made: its name and its picture
    /// and no recording.
    editing: Option<Edited>,
    /// The recording being listened to: the start is not known yet.
    listening: bool,
    /// A save running.
    saving: bool,
}

impl NewVoice {
    /// `at` as where the strip can start: with a stripful after it.
    fn looked(&self, at: f64) -> f64 {
        let last = (self.duration - STRIP_SECONDS).max(0.0);
        if at.is_finite() { at.clamp(0.0, last) } else { 0.0 }
    }

    /// The strip's bars: how loud the recording is over the stretch on
    /// show, against the loudest of it all, so a quiet one is seen too.
    fn bars(&self) -> Vec<f32> {
        let loudest = self.levels.iter().copied().fold(1e-4, f32::max);
        let frames = |seconds: f64| (seconds / voices::FRAME_SECONDS) as usize;
        let span = self.duration.min(STRIP_SECONDS) / STRIP_BARS as f64;
        (0..STRIP_BARS)
            .map(|bar| {
                let from = frames(self.look + span * bar as f64).min(self.levels.len());
                let to = frames(self.look + span * (bar + 1) as f64)
                    .max(from + 1)
                    .min(self.levels.len());
                self.levels[from..to].iter().copied().fold(0.0, f32::max) / loudest
            })
            .collect()
    }
}

/// The speech sheet's state.
#[derive(Default)]
pub struct SpeechPane {
    pub open: bool,
    /// The title the words came from, and where the sound lands. None
    /// reads a script of its own at the playhead.
    pub clip: Option<String>,
    pub text: String,
    /// Row in the chosen model's voices; see [`SpeechPane::offered`].
    pub voice: usize,
    /// Row in the installed voice model list.
    pub model: usize,
    /// The family of the chosen model, which is which voices are offered
    /// and which of the dials below are read.
    pub family: Family,
    /// The language whose voices the list offers, as a BCP 47 code: for
    /// a model whose voices each read one language (Kokoro). None offers
    /// them all.
    pub language: Option<String>,
    /// The rate, `0.5..=2`; the phone's voice.
    pub speed: f32,
    /// Reading in a sample from the bin rather than a named voice;
    /// Chatterbox, which reads in a recording.
    pub use_sample: bool,
    /// Row of [`SpeechPane::samples`]: which recording.
    pub sample: usize,
    /// Seconds into the sample the voice is taken from: the first ten
    /// seconds from there are what the model listens to, and the start of
    /// a recording is not always where the speaking is.
    pub reference_start: f64,
    pub running: bool,
    /// How far the running read looks.
    pub pace: Pace,
    /// The model and the length of the running read: what its timing is
    /// kept by.
    reading: Option<(String, f32)>,
    /// How long each model took this session, for the next read's bar.
    timings: Timings,
    pub message: String,
    /// Where the running read will land on the timeline, in seconds.
    landing: f64,
    /// Who can speak, from the voice model on disk.
    pub speakers: Vec<VoiceInfo>,
    /// The voices the user saved, newest first: rows of the voice list
    /// for a model that reads in a recording. See `meatika_host::voices`.
    pub saved: Vec<SavedVoice>,
    /// The saved voice being read in, by its row of `saved`, in place of
    /// a named one.
    pub saved_voice: Option<usize>,
    /// The style the speech lands in: a row of [`STYLES`].
    pub style: Option<usize>,
    /// What the sample is to be saved as, and with which picture.
    pub save_name: String,
    pub save_picture: Option<PathBuf>,
    /// A save running.
    pub saving: bool,
    /// The Voices shelf's New voice sheet, which keeps a voice of its own
    /// beside this sheet's.
    pub new_voice: NewVoice,
    /// Each saved voice's picture, read once, by its id: the rows are
    /// published on every frame of playback.
    pictures: std::cell::RefCell<std::collections::HashMap<String, slint::Image>>,
    /// The running read's words, for its captions.
    said: String,
    /// The voice row whose recording is being fetched or read, by its card.
    pub previewing: Option<String>,
}

/// One row of the voice list.
enum VoiceRow {
    /// A voice a model or the account names.
    Named(VoiceInfo),
    /// A recording of the user's own, kept on this machine.
    Saved(SavedVoice),
}

impl VoiceRow {
    /// What its preview plays under.
    fn card(&self) -> String {
        match self {
            VoiceRow::Named(voice) => format!("voice-{}", voice.id),
            VoiceRow::Saved(voice) => format!("voice-saved-{}", voice.id),
        }
    }
}

/// What a voice says of itself, in the language it reads.
fn preview_line(language: Option<&str>) -> &'static str {
    match language.map(|code| code.split('-').next().unwrap_or(code)) {
        Some("es") => "Hola, así suena mi voz.",
        Some("fr") => "Bonjour, voici ma voix.",
        Some("it") => "Ciao, questa è la mia voce.",
        Some("pt") => "Olá, esta é a minha voz.",
        Some("de") => "Hallo, so klingt meine Stimme.",
        Some("hi") => "नमस्ते, यह मेरी आवाज़ है।",
        Some("ja") => "こんにちは、これが私の声です。",
        Some("zh" | "cmn") => "你好，这就是我的声音。",
        _ => "Hello, this is how my voice sounds.",
    }
}

/// Reads a request: the many-voices model in a process of its own where
/// the machine can start one, as captions are, so its runtime failing
/// there costs the read and never the editor. MEATIKA_SPEAK_IN_PROCESS
/// keeps it here.
fn read_aloud(
    apart: bool,
    dirs: &meatika_host::AppDirs,
    speech: &meatika_speech::Speech,
    request: &meatika_speech::tts::SpeakRequest,
    report: impl FnMut(JobStage) + Clone + Send + 'static,
) -> Result<meatika_speech::tts::SpeakResult, Halt> {
    let program = apart
        .then(|| {
            std::env::var_os("MEATIKA_SPEAK_IN_PROCESS")
                .is_none()
                .then(std::env::current_exe)
                .and_then(Result::ok)
        })
        .flatten();
    if let Some(program) = program
        && let Some(spoken) =
            meatika_speech::apart::speak(&program, dirs, request, report.clone())
    {
        return spoken;
    }
    speech.speak(dirs, request, report)
}

/// On a desk with room in its dock, Text to speech is a pane of it, as
/// Keyframes is; on a phone or in the compact dock it is a sheet. The pane
/// being in the dock and the tool being open are one fact there, kept so
/// from whichever side moved: the tool opened or closed (the tray's Speak,
/// the menu, the Voices shelf, the sheet's ×), or the dock changed by hand
/// (the switcher put the pane in, took it out, or swapped it away).
impl Studio {
    /// After the tool was opened or closed, or the window crossed
    /// `COMPACT_WIDTH`: an open tool gets its pane where there is room for
    /// one, and a closed one gives its pane back. A dock of one seat keeps
    /// it, as a window with no seats has nowhere to put anything back.
    pub(crate) fn speech_to_dock(&mut self) {
        let docked = self.dock.contains(PaneKind::Speech);
        if self.speech.open && !docked && !self.compact {
            crate::add_pane(self, PaneKind::Speech);
        } else if !self.speech.open
            && docked
            && matches!(self.dock, crate::dock::Dock::Split { .. })
            && let Some(path) = self.dock.path_of(PaneKind::Speech)
        {
            self.dock.remove_leaf(&path);
        }
        self.speech_docked = self.dock.contains(PaneKind::Speech);
        if self.speech_docked != docked {
            self.remember_layout_soon();
        }
    }

    /// After the dock changed by hand: a pane put in opens the tool on what
    /// is selected, the way the menu does, and one taken out puts the tool
    /// away. A read under way goes on either way, and shows again with the
    /// pane.
    pub(crate) fn speech_from_dock(&mut self) {
        let docked = self.dock.contains(PaneKind::Speech);
        if docked && !self.speech.open {
            self.handle(Msg::Speech(SpeechMsg::Open));
        } else if !docked && self.speech_docked && self.speech.open {
            self.speech.open = false;
        }
        self.speech_docked = self.dock.contains(PaneKind::Speech);
    }
}

impl SpeechPane {
    /// The voice models on disk changed - one was downloaded, or removed.
    /// The panel stays on the model it was on if that is still there, by
    /// what it is and not by its row, which moves; else it takes the one in
    /// use, with that model's voices.
    pub fn models_changed(&mut self, voices: &[ModelState]) {
        if self.running {
            return;
        }
        let families: Vec<(Family, bool)> = installed(voices)
            .iter()
            .map(|model| (family_of(&model.id), model.active))
            .collect();
        if families
            .get(self.model)
            .is_some_and(|(family, _)| *family == self.family)
        {
            return;
        }
        self.model = families
            .iter()
            .position(|(family, _)| *family == self.family)
            .or_else(|| families.iter().position(|(_, active)| *active))
            .unwrap_or(0);
        let family = families
            .get(self.model)
            .map(|(family, _)| *family)
            .unwrap_or_default();
        self.reads_with(family);
    }

    /// Reads with the model of `family` from here on.
    fn reads_with(&mut self, family: Family) {
        // Another model may read with other voices: the list is
        // rebuilt, and the row points at a voice on it.
        let chosen = self.offered().get(self.voice).map(|voice| voice.id);
        self.family = family;
        // A model whose voices read the language chosen keeps it,
        // and one whose voices read anything leaves it for later.
        let languages = self.languages();
        if !languages.is_empty()
            && !self
                .language
                .as_deref()
                .is_some_and(|code| languages.contains(&code))
        {
            self.language = self.default_language();
        }
        self.voice = self.voice_row(chosen);
        if self.sample_voice().is_none() {
            self.saved_voice = None;
        }
    }

    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: SpeechMsg, studio: &mut Studio) {
        match msg {
            // A reading in progress is shown as it is when the panel is
            // asked for again: closing it never stopped the reading.
            SpeechMsg::Prepare => {
                if !self.open && !self.running {
                    self.update(SpeechMsg::Open, studio);
                    self.open = false;
                }
            }
            SpeechMsg::Open if self.running => self.open = true,
            SpeechMsg::Open => {
                // The account's voices may have changed on the website.
                if studio.account.signed_in() {
                    crate::panes::account::cloud_voices(studio);
                }
                let title = studio.sole_selection().and_then(|id| {
                    let clip = studio.clip(&id)?;
                    // A caption is said already, by what it is heard in:
                    // only a title of its own is a script.
                    if doc_view::lane(studio.doc(), clip.lane)?.captions.is_some() {
                        return None;
                    }
                    let words = doc_view::title(clip)?.content.clone();
                    Some((id, words))
                });
                let installed = installed(&studio.settings.voices);
                let model = installed.iter().position(|model| model.active).unwrap_or(0);
                let language = self.language.take();
                let family = installed
                    .get(model)
                    .map(|model| family_of(&model.id))
                    .unwrap_or_default();
                *self = SpeechPane {
                    open: true,
                    clip: title.as_ref().map(|(id, _)| id.clone()),
                    text: title.map(|(_, words)| words).unwrap_or_default(),
                    voice: 0,
                    model,
                    family,
                    speed: 1.0,
                    use_sample: false,
                    sample: 0,
                    reference_start: 0.0,
                    speakers: std::mem::take(&mut self.speakers),
                    timings: std::mem::take(&mut self.timings),
                    saved: std::mem::take(&mut self.saved),
                    new_voice: std::mem::take(&mut self.new_voice),
                    pictures: std::mem::take(&mut self.pictures),
                    ..SpeechPane::default()
                };
                // The voice chosen last time, if the model reads with it;
                // and the selected clip's recording as the sample to start
                // from, since that is the voice most likely wanted.
                let wanted = studio.prefs.tts_voice;
                // The language that voice reads; else the one chosen
                // before; else the interface's.
                self.language = wanted
                    .and_then(|id| self.language_of(id))
                    .or(language)
                    .or_else(|| self.default_language());
                self.voice = self.voice_row(wanted);
                self.sample = self.default_sample(studio);
            }
            SpeechMsg::OpenWith(choice) => {
                if !self.running {
                    self.update(SpeechMsg::Open, studio);
                    self.choose(choice, studio);
                } else {
                    self.open = true;
                }
            }
            SpeechMsg::SaveNameEdited(name) => self.save_name = name,
            SpeechMsg::PicturePicked(path) => self.save_picture = Some(path),
            SpeechMsg::SaveVoice => self.save_voice(studio),
            SpeechMsg::VoiceSaved(result) => {
                self.saving = false;
                match *result {
                    Ok(voice) => {
                        self.reload_saved(studio);
                        // Read in it from here on: it is the voice that
                        // was being read in, now under its name.
                        self.saved_voice = self.saved.iter().position(|held| held.id == voice.id);
                        if self.saved_voice.is_some() {
                            self.use_sample = false;
                        }
                        self.save_name.clear();
                        self.save_picture = None;
                        studio.notify(&tf("voices.saved", &[&voice.name]), false);
                    }
                    Err(error) => self.message = error,
                }
            }
            SpeechMsg::ForgetVoice(id) => {
                let Some(voice) = self.saved.iter().find(|voice| voice.id == id).cloned() else {
                    return;
                };
                match voices::remove(&voice) {
                    Ok(()) => {
                        self.saved_voice = None;
                        self.reload_saved(studio);
                        studio.notify(&tf("voices.removed", &[&voice.name]), false);
                    }
                    Err(error) => studio.notify(&error, true),
                }
            }
            SpeechMsg::NewVoiceOpen => {
                if !self.new_voice.saving {
                    self.close_new_voice(studio);
                    self.new_voice.open = true;
                    // Wearing a picture from the start: one to change, not
                    // one more thing to do.
                    self.new_voice.picture = Portrait::Profile(0);
                }
            }
            SpeechMsg::EditVoice(index) => self.edit_voice(index, studio),
            SpeechMsg::VoiceEdited(result) => {
                self.new_voice.saving = false;
                match result {
                    Ok(name) => {
                        self.close_new_voice(studio);
                        studio.notify(&tf("voices.changed", &[&name]), false);
                    }
                    Err(error) => self.new_voice.message = error,
                }
            }
            SpeechMsg::ImportVoice(source) => {
                if !self.new_voice.saving {
                    self.drop_take(studio);
                    self.hear_new(source, false);
                }
            }
            SpeechMsg::NewVoiceRecord => self.record_new(studio),
            SpeechMsg::NewVoiceRecorded => self.recorded_new(),
            SpeechMsg::NewVoiceListen => {
                if let Some(source) = self.new_voice.source.clone() {
                    if studio.source.as_ref().is_some_and(|held| held.card == TAKE_CARD) {
                        studio.source_toggle();
                    } else {
                        let part = self.new_voice.part;
                        studio.preview_part(TAKE_CARD, &self.new_voice.name, &source, part);
                    }
                }
            }
            SpeechMsg::NewVoiceClear => {
                if !self.new_voice.saving {
                    self.drop_take(studio);
                }
            }
            SpeechMsg::NewVoiceProfile(row) => {
                let next = usize::try_from(row)
                    .ok()
                    .filter(|row| *row < PROFILES.len())
                    .map_or(Portrait::Initial, Portrait::Profile);
                self.new_voice.picture = next;
            }
            SpeechMsg::VoiceHeard(source, heard) => {
                // An answer about a recording the sheet has since let go
                // of is not the sheet's.
                let sheet = &mut self.new_voice;
                if !sheet.open || sheet.source.as_ref() != Some(&source) {
                    return;
                }
                sheet.listening = false;
                match *heard {
                    Ok(heard) => {
                        let end = (heard.start + voices::SAMPLE_SECONDS).min(heard.duration);
                        sheet.duration = heard.duration;
                        sheet.part = (heard.start.min(end), end);
                        sheet.levels = heard.levels;
                        // The kept part in the middle of what is shown.
                        sheet.look = sheet.looked((heard.start + end - STRIP_SECONDS) / 2.0);
                    }
                    // Nothing to keep a voice from: another is asked for,
                    // and the sheet says why.
                    Err(error) => {
                        self.drop_take(studio);
                        self.new_voice.message = error;
                    }
                }
            }
            SpeechMsg::NewVoiceNameEdited(name) => self.new_voice.name = name,
            SpeechMsg::NewVoiceTrimmed(which, at) => {
                // What is heard is the part as it was.
                if studio.source.as_ref().is_some_and(|held| held.card == TAKE_CARD) {
                    studio.close_source();
                }
                let sheet = &mut self.new_voice;
                sheet.part = trimmed(which, f64::from(at), sheet.part, sheet.duration);
            }
            SpeechMsg::NewVoiceLooked(at) => {
                self.new_voice.look = self.new_voice.looked(f64::from(at));
            }
            SpeechMsg::NewVoicePicturePicked(path) => {
                match slint::Image::load_from_path(&path) {
                    Ok(image) => {
                        self.new_voice.message.clear();
                        self.new_voice.picture = Portrait::Own(path, image);
                    }
                    Err(_) => self.new_voice.message = t("voices.pictureUnread"),
                }
            }
            SpeechMsg::NewVoiceSave => self.save_new_voice(studio),
            SpeechMsg::NewVoiceSaved(result) => {
                self.new_voice.saving = false;
                match *result {
                    Ok(voice) => {
                        self.close_new_voice(studio);
                        // Cloned to be read in: it is the voice from here.
                        self.reload_saved(studio);
                        self.message.clear();
                        self.choose(VoiceChoice::Saved(voice.id.clone()), studio);
                        studio.notify(&tf("voices.saved", &[&voice.name]), false);
                    }
                    Err(error) => self.new_voice.message = error,
                }
            }
            SpeechMsg::NewVoiceClose => {
                if !self.new_voice.saving {
                    self.close_new_voice(studio);
                }
            }
            SpeechMsg::ClearStyle => self.style = None,
            SpeechMsg::CaptionedChanged(on) => {
                studio.prefs.speech_captions = Some(on);
                studio.prefs.save(&studio.host.dirs);
            }
            SpeechMsg::Close => self.open = false,
            SpeechMsg::TextEdited(text) => self.text = text,
            // The row past the named voices is "Clone from a sample…":
            // the sample switch, turned on from where a voice is chosen.
            // Past them, the saved voices, for a model that reads in one.
            SpeechMsg::VoiceChanged(index) => {
                let index = index.max(0) as usize;
                let named = self.offered().len();
                let saved = self.saved_offered();
                if index < named {
                    self.voice = index;
                    self.saved_voice = None;
                } else if index < named + saved
                    && let Some(id) = self.saved.get(index - named).map(|voice| voice.id.clone())
                {
                    // Read by a model that reads in a recording, turned to
                    // here when the one chosen does not.
                    self.message.clear();
                    self.choose(VoiceChoice::Saved(id), studio);
                }
            }
            SpeechMsg::PreviewVoice(index) => self.preview_voice(index, studio),
            SpeechMsg::PreviewReady(card, ready) => {
                // Another row pressed meanwhile is the one wanted.
                if self.previewing.as_deref() != Some(card.as_str()) {
                    return;
                }
                self.previewing = None;
                match *ready {
                    Ok((name, file)) => studio.preview_once(&card, &name, &file),
                    Err(error) => studio.notify(&error, true),
                }
            }
            SpeechMsg::DeleteVoice(index) => match self.voice_at(index) {
                Some(VoiceRow::Saved(voice)) => {
                    self.update(SpeechMsg::ForgetVoice(voice.id), studio);
                }
                Some(VoiceRow::Named(voice)) => {
                    let Some(kept) = own_cloud(studio, voice.id) else {
                        return;
                    };
                    let dirs = studio.host.dirs.clone();
                    crate::host::spawn_long(
                        move || {
                            meatika_speech::cloud::remove(&dirs, &kept.key)
                                .map_err(|why| why.to_string())
                        },
                        cloud_changed,
                    );
                }
                None => {}
            },
            SpeechMsg::CloudVoiceChanged(result) => {
                self.voice = self.voice.min(self.offered().len().saturating_sub(1));
                if let Err(error) = result {
                    studio.notify(&error, true);
                }
            }
            SpeechMsg::CloudVoiceMade(result) => {
                self.new_voice.saving = false;
                match result {
                    Ok(number) => {
                        let name = self.new_voice.name.trim().to_owned();
                        self.close_new_voice(studio);
                        self.voice = self.voice_row(Some(number));
                        self.saved_voice = None;
                        self.use_sample = false;
                        studio.notify(&tf("voices.saved", &[&name]), false);
                    }
                    Err(error) => self.new_voice.message = error,
                }
            }
            SpeechMsg::ModelChanged(index) => {
                self.model = index.max(0) as usize;
                let family = installed(&studio.settings.voices)
                    .get(self.model)
                    .map(|model| family_of(&model.id))
                    .unwrap_or_default();
                self.reads_with(family);
            }
            SpeechMsg::LanguageChanged(index) => {
                let code = self
                    .languages()
                    .get(index.max(0) as usize)
                    .map(|code| code.to_string());
                if code.is_some() && code != self.language {
                    self.language = code;
                    self.voice = self.voice_row(None);
                }
            }
            SpeechMsg::SpeedChanged(speed) => {
                self.speed = if speed.is_finite() {
                    speed.clamp(SPEEDS.0, SPEEDS.1)
                } else {
                    1.0
                }
            }
            SpeechMsg::ReferenceStartChanged(seconds) => {
                self.reference_start = if seconds.is_finite() {
                    f64::from(seconds.max(0.0))
                } else {
                    0.0
                }
            }
            SpeechMsg::UseSampleChanged(on) => self.use_sample = on,
            SpeechMsg::SampleChanged(index) => {
                self.sample = index.max(0) as usize;
                self.reference_start = 0.0;
            }
            SpeechMsg::Begin => self.run(studio),
            // Stops the read. A pane of the dock stays where it is, with the
            // words still in it; only a sheet over the editor goes (#1025).
            SpeechMsg::Cancel => {
                studio.host.speech.cancel();
                meatika_speech::apart::cancel_speech();
                self.running = false;
                if !studio.speech_docked {
                    self.open = false;
                }
            }
            SpeechMsg::Progress(stage) => self.pace.report(stage),
            SpeechMsg::Finished(result) => {
                self.running = false;
                if let (Ok(_), Some((model, chars))) = (result.as_ref(), self.reading.take()) {
                    self.timings.keep(&model, self.pace.learned(chars));
                }
                match *result {
                    Ok(summary) => {
                        // Marked as read aloud: the bin shelves it under
                        // Generated › Speech, apart from the imports.
                        let mut media = summary.to_new_media();
                        media.origin = Some(MediaOrigin::Speech);
                        let created = studio.apply(Command::AddMedia { media });
                        let media_id = created.and_then(|id| id.typed::<MediaId>()).or_else(|| {
                            doc_view::media_at_path(studio.committed(), &summary.path)
                                .map(|(id, _)| id)
                        });
                        // A pane of the dock stays open for the next line
                        // (#1025); a sheet steps aside to show the clip.
                        if !studio.speech_docked {
                            self.open = false;
                        }
                        self.message.clear();
                        if let Some(media) = media_id {
                            self.land(studio, media, summary.duration.unwrap_or(0.0));
                        }
                    }
                    // Asked for: a sheet is already on its way down, and a
                    // pane of the dock stays.
                    Err(Halt::Cancelled) => {
                        if !studio.speech_docked {
                            self.open = false;
                        }
                    }
                    // Closed while it ran: the panel is not there to say
                    // it, so the notice does, and the panel too next time.
                    Err(Halt::Failed(error)) => {
                        if !self.open {
                            studio.notify(&error, true);
                        }
                        self.message = error;
                    }
                }
            }
        }
    }

    /// Lays a finished read down: on a sound lane where it was asked for,
    /// or right after the speech already there, so lines read one after
    /// another follow each other; in its style, and with its captions when
    /// they are wanted. One undo takes all of it off the timeline; the
    /// sound stays in the bin.
    fn land(&mut self, studio: &mut Studio, media: MediaId, seconds: f64) {
        let start = after_speech(&speech_spans(studio), self.landing, seconds);
        let style = self.style.and_then(|row| STYLES.get(row));
        let words = std::mem::take(&mut self.said);
        let captioned = studio.prefs.speech_captions.unwrap_or(true);
        // The next line goes at the playhead, not at this title again.
        self.clip = None;
        studio.as_one_step(|studio, step| {
            let Some(item) = studio
                .apply_step(
                    step,
                    Command::AddClipAtFirstFree {
                        media,
                        start: doc_view::tick(start),
                    },
                )
                .and_then(|id| id.typed::<ItemId>())
            else {
                return;
            };
            if let Some(style) = style {
                studio.apply_step(
                    step,
                    Command::UpdateClip {
                        item,
                        patch: ItemPatch {
                            filters: Some(
                                style
                                    .effects
                                    .iter()
                                    .map(|id| doc_view::new_effect(id))
                                    .collect(),
                            ),
                            ..ItemPatch::default()
                        },
                    },
                );
            }
            if captioned
                && let Some(captions) = crate::panes::captions::speech_captions(
                    studio, &words, item, start, seconds,
                )
            {
                studio.apply_step(step, captions);
            }
            studio.selection = vec![item.to_string()];
        });
        studio.notify(&t("speech.voiceAddedTimeline"), false);
    }

    /// Reads the script on a worker: the WAV lands in the bin and on the
    /// timeline, at the title's start or at the playhead.
    fn run(&mut self, studio: &mut Studio) {
        let text = self.text.trim().to_owned();
        if text.is_empty() {
            self.message = t("speech.nothingToReadYet");
            return;
        }
        let Some((model, megabytes)) = installed(&studio.settings.voices)
            .get(self.model)
            .map(|model| (model.id.clone(), model.megabytes))
        else {
            self.message = t("speech.downloadVoiceModelFirst");
            return;
        };
        // A sample voice is a recording of the sheet's choosing, handed over
        // as the request's reference under the family's own id for one.
        // Otherwise the voice is one the model names.
        let saved = self
            .saved_voice
            .filter(|_| !self.use_sample)
            .and_then(|row| self.saved.get(row));
        let (voice, reference) = if let Some(saved) = saved {
            let Some(voice) = self.sample_voice() else {
                self.message = t("speech.needsCloningModel");
                return;
            };
            (
                voice,
                Some(Reference {
                    path: saved.sample().to_string_lossy().into_owned(),
                    start: 0.0,
                }),
            )
        } else if self.use_sample {
            let Some(voice) = self.sample_voice() else {
                self.message = t("speech.modelReadsOnlyOwn");
                return;
            };
            let Some(sample) = self.sample_media(studio).cloned() else {
                self.message = t("speech.pickSampleVoice");
                return;
            };
            let start = self.reference_offset(length_of(&sample));
            (
                voice,
                Some(Reference {
                    path: sample.path,
                    start,
                }),
            )
        } else {
            let Some(voice) = self.offered().get(self.voice).map(|speaker| speaker.id) else {
                self.message = t("speech.noVoiceRead");
                return;
            };
            (voice, None)
        };
        let Some(project) = studio
            .session
            .as_ref()
            .map(|session| session.path().to_owned())
        else {
            return;
        };
        self.said.clone_from(&text);
        // Remembered: the voice chosen is the voice wanted next time. A
        // sample is a recording in one project, and is not.
        if !self.use_sample && saved.is_none() {
            studio.prefs.tts_voice = Some(voice);
            studio.prefs.save(&studio.host.dirs);
        }
        self.landing = self
            .clip
            .as_ref()
            .and_then(|id| studio.clip(id))
            .map(doc_view::start_s)
            .unwrap_or(f64::from(studio.playhead));
        // The read as the bar lays it out: the model loaded unless it
        // still is, the recording the voice comes from read in (the
        // phone's voice has none), and the reading at the pace the last
        // read with this model measured, or the model's usual pace.
        let chars = text.chars().count() as f32;
        let learned = self.timings.get(&model);
        let loaded = studio.host.speech.loaded_model().as_deref() == Some(model.as_str());
        let load = if loaded {
            0.0
        } else {
            learned.load.unwrap_or(0.5 + megabytes / 150.0)
        };
        let per_char = learned
            .per_unit
            .unwrap_or(reading_pace(self.family) / CHARS_PER_SECOND / self.rate());
        let mut plan = vec![(Stage::Loading, load)];
        if matches!(self.family, Family::Chatterbox | Family::Pocket) {
            plan.push((Stage::Reading, 0.3));
        }
        plan.push((Stage::Working, chars * per_char));
        self.pace = Pace::new(plan);
        self.reading = Some((model.clone(), chars));
        let request = meatika_speech::tts::SpeakRequest {
            model_id: model,
            voice,
            reference,
            text,
            speed: self.rate(),
            project,
        };
        let dirs = studio.host.dirs.clone();
        let speech = Arc::clone(&studio.host.speech);
        self.running = true;
        self.message.clear();
        let epoch = crate::host::project_epoch();
        let apart = self.family == Family::Kokoro;
        spawn_long_in_project(
            move || {
                let report = move |stage: JobStage| {
                    on_ui_in_project(epoch, move |studio, _, _| {
                        studio.handle(Msg::Speech(SpeechMsg::Progress(stage)));
                    });
                };
                let spoken = read_aloud(apart, &dirs, &speech, &request, report)?;
                let summary = media::probe(&spoken.path)?;
                Ok::<_, Halt>(summary)
            },
            |studio, _, _, result| {
                studio.handle(Msg::Speech(SpeechMsg::Finished(Box::new(result))))
            },
        );
    }

    /// What the sheet's script would take to say, for the line under it.
    fn estimate(&self, studio: &Studio) -> String {
        let chars = self.text.trim().chars().count();
        if chars == 0 {
            return t("speech.nothingToReadYet");
        }
        let seconds = chars as f32 / CHARS_PER_SECOND / self.rate();
        let whole = seconds.round() as i32;
        let voice = if self.use_sample {
            self.sample_media(studio)
                .map(|sample| sample.name.clone())
                .unwrap_or_default()
        } else if let Some(saved) = self.saved_voice.and_then(|row| self.saved.get(row)) {
            saved.name.clone()
        } else {
            self.offered()
                .get(self.voice)
                .map(|speaker| speaker_names(speaker).0)
                .unwrap_or_default()
        };
        tf(
            "speech.aboutInCharacters",
            &[&(whole / 60), &format!("{:02}", whole % 60), &voice, &chars],
        )
    }

    /// Whether the chosen model reads at a speed of the sheet's choosing.
    /// Chatterbox does not: it reads at its own pace, and the sheet does
    /// not offer what the engine would ignore.
    pub fn reads_at_a_pace(&self) -> bool {
        !matches!(self.family, Family::Chatterbox | Family::Pocket)
    }

    /// The rate the request carries: the slider's, or 1 for a model that
    /// reads at its own.
    fn rate(&self) -> f32 {
        if self.reads_at_a_pace() {
            self.speed
        } else {
            1.0
        }
    }

    /// The id under which the chosen model reads in a recording of the
    /// sheet's choosing; None for a model that reads only with its own
    /// speakers.
    fn sample_voice(&self) -> Option<i32> {
        match self.family {
            Family::System | Family::Kokoro | Family::Cloud => None,
            Family::Chatterbox => Some(CHATTERBOX_CLONE),
            Family::Pocket => meatika_speech::tts::pocket_clone(
                self.language
                    .as_deref()
                    .unwrap_or(meatika_speech::tts::POCKET_FIRST),
            ),
        }
    }

    /// The recordings a voice can be taken from: everything in the bin with
    /// sound in it, in the bin's order.
    pub fn samples<'a>(&self, studio: &'a Studio) -> Vec<(MediaId, &'a Media)> {
        doc_view::bin(studio.committed())
            .filter(|(_, item)| item.has_sound)
            .collect()
    }

    /// The chosen sample.
    fn sample_media<'a>(&self, studio: &'a Studio) -> Option<&'a Media> {
        self.samples(studio)
            .get(self.sample)
            .map(|(_, media)| *media)
    }

    /// The row to open the sample list on: the selected clip's recording,
    /// when one clip with sound in it is selected, else the first.
    fn default_sample(&self, studio: &Studio) -> usize {
        studio
            .sole_selection()
            .and_then(|id| studio.clip(&id))
            .filter(|clip| matches!(studio.kind(clip), Kind::Video | Kind::Audio))
            .and_then(doc_view::media_id)
            .and_then(|media| self.samples(studio).iter().position(|(id, _)| *id == media))
            .unwrap_or(0)
    }

    /// How far into a recording of `duration` the voice is taken from: what
    /// the sheet asked for, held short of the end so there is always at
    /// least a second of sound left to listen to.
    fn reference_offset(&self, duration: f64) -> f64 {
        self.reference_start.clamp(0.0, (duration - 1.0).max(0.0))
    }

    /// The voices the chosen model reads with, in table order.
    pub fn offered(&self) -> Vec<&VoiceInfo> {
        // The family's clone id is not a voice to pick from a list: it is
        // what a sample is sent under, and the sample switch offers it.
        self.speakers
            .iter()
            .filter(|speaker| speaker.family == self.family && !is_clone(speaker.id))
            .filter(|speaker| {
                self.language.is_none()
                    || speaker.language.is_none()
                    || speaker.language == self.language
            })
            .collect()
    }

    /// The languages the chosen model's voices read, in its table's
    /// order: the language list. Empty for a model whose voices read
    /// whatever they are given.
    pub fn languages(&self) -> Vec<&str> {
        let mut codes: Vec<&str> = Vec::new();
        for speaker in &self.speakers {
            if speaker.family == self.family
                && let Some(code) = speaker.language.as_deref()
                && !codes.contains(&code)
            {
                codes.push(code);
            }
        }
        codes
    }

    /// The language list's rows: each language in its own name, as a
    /// language list is read by someone looking for theirs.
    pub fn language_rows(&self) -> Vec<SharedString> {
        self.languages()
            .into_iter()
            .map(|code| SharedString::from(language_name(code)))
            .collect()
    }

    /// The language voice `id` reads, where it reads only one.
    fn language_of(&self, id: i32) -> Option<String> {
        self.speakers
            .iter()
            .find(|speaker| speaker.id == id)
            .and_then(|speaker| speaker.language.clone())
    }

    /// The language the list starts on: the interface's, where a voice
    /// reads it, else the first. Kokoro's voices of every language are
    /// what a speaker of each one is looking for.
    fn default_language(&self) -> Option<String> {
        let languages = self.languages();
        language_for_locale(&crate::i18n::current(), &languages)
            .or_else(|| languages.first().copied())
            .map(str::to_owned)
    }

    /// The row of `wanted` among the offered voices, or of the family's
    /// default, or the first.
    fn voice_row(&self, wanted: Option<i32>) -> usize {
        let offered = self.offered();
        let default = match self.family {
            Family::System => DEFAULT_SYSTEM_VOICE,
            Family::Kokoro => DEFAULT_KOKORO_VOICE,
            Family::Chatterbox => DEFAULT_CHATTERBOX_VOICE,
            Family::Pocket => DEFAULT_POCKET_VOICE,
            // The account's list is its own: its first voice.
            Family::Cloud => -1,
        };
        wanted
            .and_then(|id| offered.iter().position(|voice| voice.id == id))
            .or_else(|| offered.iter().position(|voice| voice.id == default))
            .unwrap_or(0)
    }

    /// How many saved voices the voice list offers: all of them. One
    /// chosen under a model that does not read in a recording turns to one
    /// that does.
    fn saved_offered(&self) -> usize {
        self.saved.len()
    }

    /// The voice at a row of the list.
    fn voice_at(&self, index: i32) -> Option<VoiceRow> {
        let index = usize::try_from(index).ok()?;
        let offered = self.offered();
        match offered.get(index) {
            Some(voice) => Some(VoiceRow::Named((*voice).clone())),
            None => self
                .saved
                .get(index - offered.len())
                .cloned()
                .map(VoiceRow::Saved),
        }
    }

    /// Which rows are the user's own: the saved voices, and the account's
    /// custom ones.
    pub fn speaker_mine_rows(&self, studio: &Studio) -> Vec<bool> {
        let own: Vec<i32> = if self.family == Family::Cloud {
            meatika_speech::cloud::voices(&studio.host.dirs)
                .into_iter()
                .filter(|voice| voice.custom)
                .map(|voice| voice.number)
                .collect()
        } else {
            Vec::new()
        };
        self.offered()
            .iter()
            .map(|voice| own.contains(&voice.id))
            .chain(self.saved.iter().map(|_| true))
            .collect()
    }

    /// Each row's card, which its preview plays under.
    pub fn speaker_card_rows(&self) -> Vec<SharedString> {
        (0..self.offered().len() + self.saved.len())
            .filter_map(|row| self.voice_at(row as i32))
            .map(|row| row.card().into())
            .collect()
    }

    /// Plays a voice: a saved one's recording, the account's own sample of
    /// one of its, and for a model on this machine a line it reads once
    /// and keeps. Pressed again, it stops.
    fn preview_voice(&mut self, index: i32, studio: &mut Studio) {
        let Some(row) = self.voice_at(index) else {
            return;
        };
        let card = row.card();
        if studio.source.as_ref().is_some_and(|held| held.card == card) {
            studio.source_toggle();
            return;
        }
        let dirs = studio.host.dirs.clone();
        let voice = match row {
            VoiceRow::Saved(voice) => {
                studio.preview_once(&card, &voice.name, &voice.sample());
                return;
            }
            VoiceRow::Named(voice) => voice,
        };
        let name = speaker_names(&voice).0;
        if voice.family == Family::Cloud {
            self.previewing = Some(card.clone());
            crate::host::spawn_long(
                move || {
                    meatika_speech::cloud::preview(&dirs, voice.id)
                        .map(|file| (name, file))
                        .map_err(|why| why.to_string())
                },
                move |studio, _, _, ready| {
                    studio.handle(Msg::Speech(SpeechMsg::PreviewReady(card, Box::new(ready))));
                },
            );
            return;
        }
        let folder = dirs.data.join("voice-previews");
        let kept = folder.join(format!("{}.wav", voice.id));
        if kept.is_file() {
            studio.preview_once(&card, &name, &kept);
            return;
        }
        // One read at a time: the model is busy.
        if self.running || self.previewing.is_some() {
            return;
        }
        let (Some(model), Some(project)) = (
            installed(&studio.settings.voices)
                .get(self.model)
                .map(|model| model.id.clone()),
            studio
                .session
                .as_ref()
                .map(|session| session.path().to_owned()),
        ) else {
            return;
        };
        self.previewing = Some(card.clone());
        let request = meatika_speech::tts::SpeakRequest {
            model_id: model,
            voice: voice.id,
            reference: None,
            text: preview_line(voice.language.as_deref()).to_owned(),
            speed: 1.0,
            project,
        };
        let speech = Arc::clone(&studio.host.speech);
        let apart = voice.family == Family::Kokoro;
        crate::host::spawn_long(
            move || {
                let spoken = read_aloud(apart, &dirs, &speech, &request, |_| {})
                    .map_err(|halt| match halt {
                        Halt::Failed(why) => why,
                        Halt::Cancelled => String::new(),
                    })?;
                // Out of the project, which it is no part of.
                std::fs::create_dir_all(&folder)
                    .and_then(|()| std::fs::copy(&spoken.path, &kept))
                    .map_err(|error| format!("{}: {error}", kept.display()))?;
                let _ = std::fs::remove_file(&spoken.path);
                Ok((name, kept))
            },
            move |studio, _, _, ready| {
                studio.handle(Msg::Speech(SpeechMsg::PreviewReady(card, Box::new(ready))));
            },
        );
    }

    /// Voice `index`, one of the user's own, on the New voice sheet with
    /// its name and its picture as they are.
    fn edit_voice(&mut self, index: i32, studio: &mut Studio) {
        if self.new_voice.saving {
            return;
        }
        let (editing, avatar) = match self.voice_at(index) {
            Some(VoiceRow::Saved(voice)) => {
                let avatar = self.saved_avatar(&voice);
                (Edited::Saved(voice), avatar)
            }
            Some(VoiceRow::Named(voice)) => match own_cloud(studio, voice.id) {
                Some(kept) => (Edited::Cloud(kept), speaker_avatar(&voice)),
                None => return,
            },
            None => return,
        };
        self.close_new_voice(studio);
        let sheet = &mut self.new_voice;
        sheet.open = true;
        sheet.name = editing.name().to_owned();
        if avatar.pictured {
            sheet.picture = Portrait::Worn(avatar.picture);
        }
        sheet.editing = Some(editing);
    }

    /// Keeps what the sheet changed of the voice on it: at once for one on
    /// this machine, on a worker for one on the account.
    fn save_edited(&mut self, studio: &mut Studio) {
        let sheet = &mut self.new_voice;
        let Some(editing) = &sheet.editing else {
            return;
        };
        let name = sheet.name.trim().to_owned();
        if name.is_empty() || sheet.saving {
            return;
        }
        let picture = match sheet.picture.file(&takes_dir(studio)) {
            Ok(picture) => picture,
            Err(error) => {
                sheet.message = error;
                return;
            }
        };
        let renamed = (name != editing.name()).then(|| name.clone());
        if renamed.is_none() && picture.is_none() {
            self.close_new_voice(studio);
            return;
        }
        sheet.message.clear();
        match editing {
            Edited::Saved(voice) => {
                let changed = voices::change(voice, renamed.as_deref(), picture.as_deref());
                self.reload_saved(studio);
                self.update(SpeechMsg::VoiceEdited(changed.map(|voice| voice.name)), studio);
            }
            Edited::Cloud(voice) => {
                let key = voice.key.clone();
                let dirs = studio.host.dirs.clone();
                sheet.saving = true;
                crate::host::spawn_long(
                    move || {
                        meatika_speech::cloud::change(
                            &dirs,
                            &key,
                            renamed.as_deref(),
                            picture.as_deref(),
                        )
                        .map(|()| name)
                        .map_err(|why| why.to_string())
                    },
                    |studio, _, _, changed| {
                        // The list may come back in another order: the
                        // voice chosen stays the one chosen.
                        let speech = &studio.speech;
                        let chosen = speech.offered().get(speech.voice).map(|voice| voice.id);
                        studio.handle(Msg::Settings(crate::panes::settings::SettingsMsg::Rescan));
                        studio.speech.voice = studio.speech.voice_row(chosen);
                        studio.handle(Msg::Speech(SpeechMsg::VoiceEdited(changed)));
                    },
                );
            }
        }
    }

    /// Whether a voice cloned now goes on the account: its voices are the
    /// ones being chosen from.
    fn clones_online(&self) -> bool {
        self.family == Family::Cloud
    }

    /// The saved voices the list offers.
    fn saved_rows(&self) -> &[SavedVoice] {
        &self.saved[..self.saved_offered()]
    }

    /// The voice list's rows: each offered voice's name, then the user's
    /// saved voices.
    pub fn speaker_rows(&self) -> Vec<SharedString> {
        self.offered()
            .iter()
            .map(|speaker| speaker_names(speaker).0.into())
            .chain(
                self.saved_rows()
                    .iter()
                    .map(|voice| voice.name.as_str().into()),
            )
            .collect()
    }

    /// The voice list's second lines: each voice's accent and gender, or
    /// where a Pocket voice comes from.
    pub fn speaker_detail_rows(&self, studio: &Studio) -> Vec<SharedString> {
        let mine = self.speaker_mine_rows(studio);
        let cloud_own: Vec<i32> = self
            .offered()
            .iter()
            .zip(&mine)
            .filter(|(_, mine)| **mine)
            .map(|(voice, _)| voice.id)
            .collect();
        self.offered()
            .iter()
            .map(|speaker| {
                if speaker.family == Family::Cloud {
                    if cloud_own.contains(&speaker.id) {
                        t("speech.savedVoice").into()
                    } else {
                        t("speech.meatikaLibrary").into()
                    }
                } else if speaker.language.is_some() && self.language.is_some() {
                    capitalised(&voice_parts(&speaker.name).2).into()
                } else {
                    speaker_names(speaker).1.into()
                }
            })
            .chain(
                self.saved_rows()
                    .iter()
                    .map(|_| t("speech.savedVoice").into()),
            )
            .collect()
    }

    /// The voice list's avatars: a voice's picture where it has one, else
    /// the first letter of its name in the colour its name picks; and a
    /// plain mark for the clone row, which is nobody yet.
    pub fn speaker_avatar_rows(&self) -> Vec<crate::ui::AvatarData> {
        self.offered()
            .iter()
            .map(|speaker| speaker_avatar(speaker))
            .chain(
                self.saved_rows()
                    .iter()
                    .map(|voice| self.saved_avatar(voice)),
            )
            .collect()
    }

    /// The model list's second lines: what each model is for, in a few
    /// words, since which one is chosen decides everything under it.
    pub fn model_detail_rows(&self, studio: &Studio) -> Vec<SharedString> {
        installed(&studio.settings.voices)
            .iter()
            .map(|model| match family_of(&model.id) {
                Family::System => t("speech.builtInSpeakersFast"),
                Family::Kokoro => t("speech.manyVoicesFast"),
                Family::Chatterbox => t("speech.studioVoiceSlow"),
                Family::Pocket => t("speech.quickVoiceFast"),
                Family::Cloud => t("speech.accountVoices"),
            })
            .map(SharedString::from)
            .collect()
    }

    /// The sample list's rows: each recording's name.
    pub fn sample_rows(&self, studio: &Studio) -> Vec<SharedString> {
        self.samples(studio)
            .iter()
            .map(|(_, item)| item.name.as_str().into())
            .collect()
    }

    /// The sample list's pictures: each recording's envelope as path
    /// commands, the same drawing the bin's card and the timeline's clip
    /// make of it, or empty while the peaks have not been read yet.
    pub fn sample_wave_rows(&self, studio: &Studio) -> Vec<SharedString> {
        self.samples(studio)
            .iter()
            .map(|(id, item)| match studio.peaks.get(&id.to_string()) {
                Some(peaks) => {
                    wave_path(peaks, 0.0, length_of(item) as f32, 64, 0.75, WAVE_FLOOR).into()
                }
                None => SharedString::new(),
            })
            .collect()
    }

    /// The sample list's second column: how long each recording is.
    pub fn sample_detail_rows(&self, studio: &Studio) -> Vec<SharedString> {
        self.samples(studio)
            .iter()
            .map(|(_, item)| {
                let whole = length_of(item).round() as i64;
                format!("{}:{:02}", whole / 60, whole % 60).into()
            })
            .collect()
    }

    /// The sheet as Slint shows it.
    pub fn data(&self, studio: &Studio) -> SpeechSheetData {
        let sample = self.sample_media(studio);
        let length = sample.map_or(0.0, length_of);
        let named = self.offered().len();
        SpeechSheetData {
            // The sheet, which is up only while the dock is not showing the
            // tool as its pane.
            open: self.open && !studio.dock.contains(PaneKind::Speech),
            text: self.text.as_str().into(),
            voice: self
                .saved_voice
                .filter(|row| *row < self.saved_offered())
                .map_or(self.voice, |row| named + row) as i32,
            voice_count: (named + self.saved_offered()) as i32,
            style: self
                .style
                .and_then(|row| STYLES.get(row))
                .map(|style| (style.name)())
                .unwrap_or_default()
                .into(),
            save_name: self.save_name.as_str().into(),
            save_picture: self
                .save_picture
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
            saving: self.saving,
            model: self.model as i32,
            language: self
                .language
                .as_deref()
                .and_then(|code| self.languages().iter().position(|held| *held == code))
                .map_or(-1, |row| row as i32),
            family: match self.family {
                Family::System => 0,
                Family::Kokoro => 1,
                Family::Chatterbox => 2,
                Family::Pocket => 3,
                Family::Cloud => 4,
            },
            speed: self.speed,
            samples_offered: self.sample_voice().is_some(),
            use_sample: self.use_sample,
            sample: self.sample as i32,
            sample_name: sample
                .map(|item| item.name.as_str())
                .unwrap_or_default()
                .into(),
            reference_length: length as f32,
            reference_start: self.reference_offset(length) as f32,
            running: self.running,
            progress: self.pace.floor,
            ceiling: self.pace.ceiling,
            step: self.pace.step,
            left: self.pace.left,
            stage: match self.pace.stage() {
                Some(Stage::Fetching) => t("speech.downloadingLanguage"),
                Some(Stage::Reading) => t("speech.readingTheSample"),
                Some(Stage::Working) => t("speech.generatingVoice"),
                _ => t("speech.loadingTheModel"),
            }
            .into(),
            ready: !installed(&studio.settings.voices).is_empty(),
            estimate: self.estimate(studio).into(),
            message: self.message.as_str().into(),
            captioned: studio.prefs.speech_captions.unwrap_or(true),
            own_count: self
                .speaker_mine_rows(studio)
                .iter()
                .filter(|mine| **mine)
                .count() as i32,
            previewing: self.previewing.as_deref().unwrap_or_default().into(),
        }
    }
}

/// The account's voice numbered `voice`, when it is one of the user's own.
fn own_cloud(studio: &Studio, voice: i32) -> Option<meatika_speech::cloud::CloudVoice> {
    meatika_speech::cloud::voice(&studio.host.dirs, voice).filter(|voice| voice.custom)
}

/// The account's list heard again after a change to it: the settings read
/// it first, and the voice list after them.
fn cloud_changed(
    studio: &mut Studio,
    _: &crate::ui::App,
    _: &crate::studio::Models,
    result: Result<(), String>,
) {
    studio.handle(Msg::Settings(crate::panes::settings::SettingsMsg::Rescan));
    studio.handle(Msg::Speech(SpeechMsg::CloudVoiceChanged(result)));
}

/// Where the timeline's speech clips are, in seconds, in time order.
fn speech_spans(studio: &Studio) -> Vec<(f64, f64)> {
    let doc = studio.committed();
    let mut spans: Vec<(f64, f64)> = doc_view::items(doc)
        .into_iter()
        .filter(|(_, item)| {
            doc_view::media_of(doc, item)
                .is_some_and(|media| media.origin == Some(MediaOrigin::Speech))
        })
        .map(|(_, item)| (doc_view::start_s(item), doc_view::end_s(item)))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    spans
}

/// The first moment from `want` on where `seconds` of speech talks over
/// none of `spans`, which are in time order.
fn after_speech(spans: &[(f64, f64)], want: f64, seconds: f64) -> f64 {
    let mut at = want;
    for (start, end) in spans {
        // A hair of overlap is rounding, not two voices at once.
        if *start < at + seconds - 1e-3 && *end > at + 1e-3 {
            at = *end;
        }
    }
    at
}

/// `tag` written into `text` at byte offset `at` - the caret, as the script
/// box reports it - with a space on whichever side is against a word, so
/// `[laugh]` lands as a word of its own and never as the tail of one. An
/// offset inside a character steps back to the character's start; one past
/// the end is the end. A trailing space is always written when the tag is
/// not already followed by one, so the caller can put the caret after it.
pub fn insert_tag(text: &str, tag: &str, at: usize) -> String {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let (before, after) = text.split_at(at);
    let lead = if before.is_empty() || before.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    let trail = if after.starts_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{before}{lead}{tag}{trail}{after}")
}

impl SpeechPane {
    /// The sheet, closed, with the voices saved on this machine.
    pub fn with_saved(dirs: &meatika_host::AppDirs) -> SpeechPane {
        SpeechPane {
            saved: voices::list(&voices::dir_in(dirs)),
            ..SpeechPane::default()
        }
    }

    /// The saved voices, read from disk again.
    pub fn reload_saved(&mut self, studio: &Studio) {
        self.saved = voices::list(&voices::dir_in(&studio.host.dirs));
        self.pictures.borrow_mut().clear();
        if self.saved_voice.is_some_and(|row| row >= self.saved.len()) {
            self.saved_voice = None;
        }
    }

    /// The sheet, just opened, on what the Audio page's card names.
    fn choose(&mut self, choice: VoiceChoice, studio: &Studio) {
        let models = installed(&studio.settings.voices);
        let pick_model = |pane: &mut SpeechPane, row: usize| {
            pane.model = row;
            pane.family = models
                .get(row)
                .map(|model| family_of(&model.id))
                .unwrap_or_default();
        };
        match choice {
            VoiceChoice::Builtin(id) => {
                let Some(family) = voice_family(id) else {
                    return;
                };
                if self.family != family {
                    match models
                        .iter()
                        .position(|model| family_of(&model.id) == family)
                    {
                        Some(row) => pick_model(self, row),
                        None => {
                            self.message = t("speech.downloadModelForVoice");
                            return;
                        }
                    }
                }
                if let Some(code) = self.language_of(id) {
                    self.language = Some(code);
                }
                self.voice = self.voice_row(Some(id));
            }
            VoiceChoice::Saved(id) => {
                if self.sample_voice().is_none() {
                    // The quick voice first: it reads a saved voice in
                    // a moment where the studio voice takes a while.
                    let reads = |family: Family| {
                        models
                            .iter()
                            .position(|model| family_of(&model.id) == family)
                    };
                    match reads(Family::Pocket).or_else(|| reads(Family::Chatterbox)) {
                        Some(row) => pick_model(self, row),
                        None => {
                            self.message = t("speech.needsCloningModel");
                            return;
                        }
                    }
                }
                self.saved_voice = self.saved.iter().position(|voice| voice.id == id);
                self.use_sample = false;
            }
            VoiceChoice::Style(row) => self.style = (row < STYLES.len()).then_some(row),
        }
    }

    /// Keeps the sample being read in as a voice of the user's own, on a
    /// worker: a few seconds of it from where the sheet listens.
    fn save_voice(&mut self, studio: &mut Studio) {
        let name = self.save_name.trim().to_owned();
        if name.is_empty() || self.saving {
            return;
        }
        let Some(sample) = self.sample_media(studio).cloned() else {
            self.message = t("speech.pickSampleVoice");
            return;
        };
        let start = self.reference_offset(length_of(&sample));
        let picture = self.save_picture.clone();
        let dir = voices::dir_in(&studio.host.dirs);
        self.saving = true;
        self.message.clear();
        crate::host::spawn_long(
            move || {
                voices::save(
                    &dir,
                    &name,
                    std::path::Path::new(&sample.path),
                    start,
                    voices::SAMPLE_SECONDS,
                    picture.as_deref(),
                    None,
                )
            },
            |studio, _, _, result| {
                studio.handle(Msg::Speech(SpeechMsg::VoiceSaved(Box::new(result))));
            },
        );
    }

    /// Puts the New voice sheet away, with what it recorded and anything
    /// one left behind by a run that did not end well.
    fn close_new_voice(&mut self, studio: &mut Studio) {
        self.drop_take(studio);
        let _ = std::fs::remove_dir_all(takes_dir(studio));
        self.new_voice = NewVoice {
            token: self.new_voice.token.wrapping_add(1),
            ..NewVoice::default()
        };
    }

    /// Lets go of the sheet's recording: silenced if it is being heard,
    /// and deleted if it was made here. One being made is stopped.
    fn drop_take(&mut self, studio: &mut Studio) {
        if studio.source.as_ref().is_some_and(|held| held.card == TAKE_CARD) {
            studio.close_source();
        }
        let sheet = &mut self.new_voice;
        sheet.token = sheet.token.wrapping_add(1);
        if let Take::On(mic, _) = std::mem::take(&mut sheet.take)
            && let Ok(take) = mic.end()
        {
            let _ = std::fs::remove_file(take.path);
        }
        if let Some(source) = sheet.source.take()
            && sheet.recorded
        {
            let _ = std::fs::remove_file(source);
        }
        sheet.recorded = false;
        sheet.listening = false;
        sheet.message.clear();
        (sheet.duration, sheet.part, sheet.look) = (0.0, (0.0, 0.0), 0.0);
        sheet.levels.clear();
    }

    /// Opens the microphone, the one voiceovers are recorded with, and
    /// records from it for the sheet until it is stopped.
    fn record_new(&mut self, studio: &mut Studio) {
        if self.new_voice.saving || !matches!(self.new_voice.take, Take::Off) {
            return;
        }
        self.drop_take(studio);
        studio.pause();
        studio.close_source();
        self.new_voice.take = Take::Opening;
        let token = self.new_voice.token;
        let wanted = studio.prefs.voiceover.device.clone();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let path = takes_dir(studio).join(format!("take-{stamp}.wav"));
        crate::host::spawn_long(
            move || {
                let mic = Microphone::open(wanted.as_deref())?;
                mic.begin(path)?;
                Ok::<_, String>(mic)
            },
            move |studio, _, _, opened| {
                let sheet = &mut studio.speech.new_voice;
                if !sheet.open || sheet.token != token {
                    // Dropped here: the device closes again.
                    if let Ok(mic) = opened
                        && let Ok(take) = mic.end()
                    {
                        let _ = std::fs::remove_file(take.path);
                    }
                    return;
                }
                match opened {
                    Ok(mic) => sheet.take = Take::On(mic, take_meter()),
                    Err(error) => {
                        log::warn!("voice: wanted a microphone for a new voice: {error}");
                        sheet.take = Take::Off;
                        sheet.message = tf("voiceover.failed", &[&error]);
                    }
                }
            },
        );
    }

    /// Stops the sheet's microphone; what it heard is the recording, when
    /// it heard enough to tell a voice from.
    fn recorded_new(&mut self) {
        let sheet = &mut self.new_voice;
        let Take::On(mic, _) = std::mem::take(&mut sheet.take) else {
            return;
        };
        let heard = mic.heard();
        let failed = mic.failed();
        match mic.end() {
            Ok(take) if take.seconds < TAKE_SECONDS.0 || !heard => {
                let _ = std::fs::remove_file(&take.path);
                sheet.message = match failed {
                    Some(error) => tf("voiceover.failed", &[&error]),
                    None if heard => t("voices.takeTooShort"),
                    None => t("voices.takeSilent"),
                };
            }
            Ok(take) => self.hear_new(take.path, true),
            Err(error) => sheet.message = tf("voiceover.failed", &[&error]),
        }
    }

    /// The New voice sheet on `source`, `recorded` in it or picked: listened
    /// to on a worker for where its voice is, the start held until that is
    /// known. A sheet with no name yet takes a picked file's.
    fn hear_new(&mut self, source: PathBuf, recorded: bool) {
        let sheet = &mut self.new_voice;
        sheet.open = true;
        sheet.message.clear();
        if sheet.name.trim().is_empty() && !recorded {
            sheet.name = source
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        sheet.source = Some(source.clone());
        sheet.recorded = recorded;
        sheet.listening = true;
        crate::host::spawn_long(
            move || {
                let heard = voices::listen(&source);
                (source, heard)
            },
            |studio, _, _, (source, heard)| {
                studio.handle(Msg::Speech(SpeechMsg::VoiceHeard(source, Box::new(heard))));
            },
        );
    }

    /// Keeps the New voice sheet's recording as a voice, on a worker: the
    /// few seconds from where the sheet's start is, under its name, with
    /// its picture.
    fn save_new_voice(&mut self, studio: &mut Studio) {
        if self.new_voice.editing.is_some() {
            self.save_edited(studio);
            return;
        }
        let sheet = &mut self.new_voice;
        let name = sheet.name.trim().to_owned();
        if name.is_empty() || sheet.listening || sheet.saving {
            return;
        }
        let Some(source) = sheet.source.clone() else {
            return;
        };
        let dir = voices::dir_in(&studio.host.dirs);
        let start = sheet.part.0;
        let length = sheet.part.1 - start;
        let picture = match sheet.picture.file(&takes_dir(studio)) {
            Ok(picture) => picture,
            Err(error) => {
                sheet.message = error;
                return;
            }
        };
        sheet.message.clear();
        sheet.saving = true;
        if self.clones_online() {
            // The same seconds, cut out beside the account's things and
            // sent up; nothing of it is kept here.
            let dirs = studio.host.dirs.clone();
            crate::host::spawn_long(
                move || {
                    let folder = dirs.data.join("cloud-voices").join("sending");
                    let cut = voices::save(&folder, &name, &source, start, length, None, None)?;
                    let made = meatika_speech::cloud::create(
                        &dirs,
                        &name,
                        &cut.sample(),
                        picture.as_deref(),
                    )
                    .map_err(|why| why.to_string());
                    let _ = voices::remove(&cut);
                    made
                },
                |studio, _, _, made| {
                    studio.handle(Msg::Settings(crate::panes::settings::SettingsMsg::Rescan));
                    studio.handle(Msg::Speech(SpeechMsg::CloudVoiceMade(made)));
                },
            );
            return;
        }
        crate::host::spawn_long(
            move || {
                voices::save(
                    &dir,
                    &name,
                    &source,
                    start,
                    length,
                    picture.as_deref(),
                    None,
                )
            },
            |studio, _, _, result| {
                studio.handle(Msg::Speech(SpeechMsg::NewVoiceSaved(Box::new(result))));
            },
        );
    }

    /// The New voice sheet as Slint shows it.
    pub fn new_voice_data(&self) -> NewVoiceData {
        let sheet = &self.new_voice;
        NewVoiceData {
            open: sheet.open,
            source: match &sheet.source {
                Some(_) if sheet.recorded => t("voices.yourRecording"),
                Some(path) => path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                None => String::new(),
            }
            .into(),
            take: match sheet.take {
                Take::Off => 0,
                Take::Opening => 1,
                Take::On(..) => 2,
            },
            message: sheet.message.as_str().into(),
            name: sheet.name.as_str().into(),
            profile: match sheet.picture {
                Portrait::Profile(row) => row as i32,
                _ => -1,
            },
            pictured: matches!(sheet.picture, Portrait::Own(..) | Portrait::Worn(_)),
            picture: match &sheet.picture {
                Portrait::Own(_, image) | Portrait::Worn(image) => image.clone(),
                _ => slint::Image::default(),
            },
            duration: sheet.duration as f32,
            start: sheet.part.0 as f32,
            end: sheet.part.1 as f32,
            look: sheet.look as f32,
            span: sheet.duration.min(STRIP_SECONDS) as f32,
            wave: if sheet.levels.is_empty() {
                SharedString::new()
            } else {
                crate::format::bars_path(&sheet.bars(), 0.6).into()
            },
            editing: sheet.editing.is_some(),
            listening: sheet.listening,
            saving: sheet.saving,
            online: self.clones_online(),
        }
    }
}

/// Where the New voice sheet keeps its recording and its picture until they
/// are a voice. Nothing else is kept there.
fn takes_dir(studio: &Studio) -> PathBuf {
    studio.host.dirs.data.join("voice-takes")
}

/// Feeds the New voice sheet's meter and clock while it records, and stops
/// it at the most it takes or when the microphone goes. Straight to the
/// window, as the voiceover's: a reading is not a publish of all of it.
fn take_meter() -> slint::Timer {
    let timer = slint::Timer::default();
    let mut shown = 0.0f32;
    let mut done = false;
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(50),
        move || {
            crate::host::Shell::with(|shell, app| {
                // Under a handler that holds the studio, a beat is skipped.
                let Ok(studio) = shell.studio.try_borrow() else {
                    return;
                };
                let Take::On(mic, _) = &studio.speech.new_voice.take else {
                    return;
                };
                shown = record::meter_position(mic.level().peak).max(shown * 0.8);
                let speech = app.global::<crate::ui::Speech>();
                speech.set_take_level(shown);
                speech.set_take_seconds(mic.seconds() as f32);
                if !done && (mic.seconds() >= TAKE_SECONDS.1 || mic.failed().is_some()) {
                    done = true;
                    crate::host::on_ui(|studio, _, _| {
                        studio.handle(Msg::Speech(SpeechMsg::NewVoiceRecorded));
                    });
                }
            });
        },
    );
    timer
}

impl SpeechPane {
    /// A saved voice's avatar: its picture, or its initial in its colour.
    pub fn saved_avatar(&self, voice: &SavedVoice) -> crate::ui::AvatarData {
        let picture = voice
            .picture_path()
            .map(|path| {
                self.pictures
                    .borrow_mut()
                    .entry(voice.id.clone())
                    .or_insert_with(|| slint::Image::load_from_path(&path).unwrap_or_default())
                    .clone()
            })
            .filter(|image| image.size().width > 0);
        crate::ui::AvatarData {
            letter: avatar_letter(&voice.name).into(),
            hue: avatar_hue(&voice.name),
            pictured: picture.is_some(),
            picture: picture.unwrap_or_default(),
        }
    }
}

/// A voice's avatar as the Audio page draws it: its initial in the colour
/// its name picks.
pub fn letter_avatar(name: &str) -> crate::ui::AvatarData {
    crate::ui::AvatarData {
        letter: avatar_letter(name).into(),
        hue: avatar_hue(name),
        ..Default::default()
    }
}

/// A voice's name and its second line, as the voice list says them. The
/// account's are called what they were called; a model's are read out of
/// the name the model has for them.
pub fn speaker_names(voice: &VoiceInfo) -> (String, String) {
    if voice.family == Family::Cloud {
        (voice.name.clone(), String::new())
    } else {
        voice_label(&voice.name)
    }
}

/// A named voice's avatar: its picture where it has one, else its initial.
pub fn speaker_avatar(voice: &VoiceInfo) -> crate::ui::AvatarData {
    let picture = voice
        .avatar
        .as_deref()
        .and_then(|path| slint::Image::load_from_path(path.as_ref()).ok());
    crate::ui::AvatarData {
        pictured: picture.is_some(),
        picture: picture.unwrap_or_default(),
        ..letter_avatar(&speaker_names(voice).0)
    }
}

/// "af_heart" as a person would say it: the name, and the accent and
/// gender its prefix encodes; "bf_ruth" is Ruth, British, female.
fn voice_label(name: &str) -> (String, String) {
    let (title, accent, gender) = voice_parts(name);
    let detail = match (accent.is_empty(), gender.is_empty()) {
        (false, false) => tf("speech.accentAndGender", &[&accent, &gender]),
        (false, true) => accent,
        _ => gender,
    };
    (title, detail)
}

/// A voice's name, accent and gender, each on its own: empty where the
/// name does not say.
fn voice_parts(name: &str) -> (String, String, String) {
    if name == "chatterbox_clone" || name == "pocket_clone" {
        return (
            t("speech.theSelectedClipsVoice"),
            t("speech.readsVoiceHeardClip"),
            String::new(),
        );
    }
    let (prefix, rest) = name.split_once('_').unwrap_or(("", name));
    let mut chars = rest.chars();
    let title = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    };
    let accent = match prefix.chars().next() {
        Some('a') => t("speech.american"),
        Some('b') => t("speech.british"),
        Some('e') => t("speech.spanish"),
        Some('f') => t("speech.french"),
        Some('h') => t("speech.hindi"),
        Some('i') => t("speech.italian"),
        Some('j') => t("speech.japanese"),
        Some('p') => t("speech.portuguese"),
        Some('z') => t("speech.chinese"),
        _ => String::new(),
    };
    let gender = match prefix.chars().nth(1) {
        Some('f') => t("speech.female"),
        Some('m') => t("speech.male"),
        _ => String::new(),
    };
    (title, accent, gender)
}

/// `text` with its first letter a capital: "female" standing alone.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// A voice language in its own name, as language lists are written so
/// each reader finds theirs; the code itself for one this does not know.
fn language_name(code: &str) -> String {
    match code {
        "en-US" => "English (US)",
        "en-GB" => "English (UK)",
        "en" => "English",
        "de" => "Deutsch",
        "es" => "Español",
        "fr" => "Français",
        "hi" => "हिन्दी",
        "it" => "Italiano",
        "ja" => "日本語",
        "zh" => "中文",
        "pt-BR" => "Português (Brasil)",
        "pt" => "Português",
        other => other,
    }
    .to_owned()
}

/// Which of `codes` the interface's locale reads: its own code, else
/// the first of its language ("pt-PT" finds "pt-BR", "en" "en-US").
pub(crate) fn language_for_locale<'a>(locale: &str, codes: &[&'a str]) -> Option<&'a str> {
    let base = |code: &str| {
        code.split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    codes
        .iter()
        .find(|code| code.eq_ignore_ascii_case(&locale.replace('_', "-")))
        .or_else(|| codes.iter().find(|code| base(code) == base(locale)))
        .copied()
}

/// The letter a voice's avatar shows: the first of its first name.
pub(crate) fn avatar_letter(name: &str) -> String {
    name.split_whitespace()
        .next()
        .and_then(|first| first.chars().next())
        .map(|letter| letter.to_uppercase().collect())
        .unwrap_or_default()
}

/// Which of the avatar palette's eight hues a voice's name picks: a hash
/// of the name (FNV-1a), so a voice keeps its colour from run to run.
pub(crate) fn avatar_hue(name: &str) -> i32 {
    let hash = name
        .to_lowercase()
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
    (hash % 8) as i32
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_recording_is_trimmed_by_either_end() {
        use super::trimmed;
        let part = (10.0, 20.0);
        // Either end moves alone while the part can be kept whole.
        assert_eq!(trimmed(0, 12.0, part, 60.0), (12.0, 20.0));
        assert_eq!(trimmed(1, 15.0, part, 60.0), (10.0, 15.0));
        // Past the most that is kept, the other end comes along.
        assert_eq!(trimmed(0, 2.0, part, 60.0), (2.0, 14.0));
        assert_eq!(trimmed(1, 30.0, part, 60.0), (18.0, 30.0));
        // Too little is not left, and neither end leaves the recording.
        assert_eq!(trimmed(0, 19.0, part, 60.0), (17.0, 20.0));
        assert_eq!(trimmed(1, 0.0, part, 60.0), (10.0, 13.0));
        assert_eq!(trimmed(1, 99.0, part, 24.0), (12.0, 24.0));
        // The whole of it moves at its length.
        assert_eq!(trimmed(2, 55.0, part, 60.0), (50.0, 60.0));
        assert_eq!(trimmed(2, -3.0, part, 60.0), (0.0, 10.0));
        // A recording shorter than the least is kept whole.
        assert_eq!(trimmed(0, 1.0, (0.0, 2.0), 2.0), (0.0, 2.0));
        assert_eq!(trimmed(1, 1.0, (0.0, 2.0), 2.0), (0.0, 2.0));
        assert_eq!(trimmed(0, f64::NAN, part, 60.0), part);
    }

    #[test]
    fn the_strip_shows_the_stretch_looked_at() {
        let mut sheet = super::NewVoice {
            duration: 100.0,
            // Quiet, and loud from the fiftieth second on.
            levels: (0..5000).map(|frame| if frame < 2500 { 0.01 } else { 0.1 }).collect(),
            ..Default::default()
        };
        assert_eq!(sheet.looked(-4.0), 0.0);
        assert_eq!(sheet.looked(90.0), 64.0);
        assert_eq!(sheet.bars().len(), super::STRIP_BARS);
        assert!(sheet.bars().iter().all(|bar| *bar < 0.2));
        sheet.look = 64.0;
        assert!(sheet.bars().iter().all(|bar| *bar == 1.0));
    }

    #[test]
    fn an_accounts_voice_is_called_what_it_was_called() {
        let voice = |family| super::VoiceInfo {
            id: 1,
            name: "john_doe".to_owned(),
            language: None,
            family,
            avatar: None,
        };
        assert_eq!(super::speaker_names(&voice(super::Family::Cloud)).0, "john_doe");
        assert_eq!(super::speaker_names(&voice(super::Family::Kokoro)).0, "Doe");
    }

    #[test]
    fn a_webp_picture_is_shown() {
        let file = std::env::temp_dir().join(format!("meatika-face-{}.webp", std::process::id()));
        image::RgbImage::from_pixel(9, 7, image::Rgb([200, 30, 30]))
            .save(&file)
            .expect("a picture");
        let shown = slint::Image::load_from_path(&file).map(|image| image.size().width);
        let _ = std::fs::remove_file(&file);
        assert_eq!(shown.ok(), Some(9));
    }

    #[test]
    fn the_ready_made_pictures_are_the_ones_shown() {
        let window = include_str!("../../ui/dialogs/new-voice.slint");
        let shown: Vec<&str> = window
            .split("voice-profiles/")
            .skip(1)
            .filter_map(|rest| rest.split(".png").next())
            .collect();
        let kept: Vec<&str> = super::PROFILES.iter().map(|(name, _)| *name).collect();
        assert_eq!(shown, kept);
        let folder = std::env::temp_dir().join(format!("meatika-profiles-{}", std::process::id()));
        for row in 0..kept.len() {
            let file = super::Portrait::Profile(row).file(&folder).unwrap().unwrap();
            assert!(slint::Image::load_from_path(&file).is_ok_and(|image| image.size().width == 192));
        }
        assert_eq!(super::Portrait::Initial.file(&folder), Ok(None));
        let _ = std::fs::remove_dir_all(&folder);
    }

    use super::{after_speech, avatar_hue, avatar_letter, insert_tag, language_for_locale, voice_label};

    /// An avatar is the first letter of the first name, in a colour the
    /// name settles: the same every time, one of the palette's eight.
    #[test]
    fn a_voice_avatar_is_its_initial_in_its_own_colour() {
        assert_eq!(avatar_letter("Bria"), "B");
        assert_eq!(avatar_letter("émile dupont"), "É");
        assert_eq!(avatar_letter(""), "");
        assert_eq!(avatar_hue("Bria"), avatar_hue("bria"));
        let hues: std::collections::HashSet<i32> = [
            "Bria", "Adam", "Heart", "Lewis", "Nova", "Sky", "Eric", "Alba",
        ]
        .iter()
        .map(|name| avatar_hue(name))
        .collect();
        assert!(hues.iter().all(|hue| (0..8).contains(hue)));
        assert!(hues.len() > 2, "names spread over the palette: {hues:?}");
    }

    /// A tag lands as a word of its own wherever the caret is: spaced off a
    /// word on either side, not doubled against a space already there, and
    /// snapped to a character when the caret is reported inside one.
    #[test]
    fn a_tag_lands_as_its_own_word() {
        assert_eq!(insert_tag("", "[laugh]", 0), "[laugh] ");
        assert_eq!(insert_tag("hello", "[laugh]", 5), "hello [laugh] ");
        assert_eq!(insert_tag("hello world", "[sigh]", 5), "hello [sigh] world");
        assert_eq!(insert_tag("hello world", "[sigh]", 6), "hello [sigh] world");
        assert_eq!(
            insert_tag("hello world", "[sigh]", 3),
            "hel [sigh] lo world"
        );
        assert_eq!(insert_tag("hi", "[chuckle]", 0), "[chuckle] hi");
        // Past the end is the end; inside "é" (two bytes) steps back to it.
        assert_eq!(insert_tag("hi", "[laugh]", 40), "hi [laugh] ");
        assert_eq!(insert_tag("café", "[laugh]", 4), "caf [laugh] é");
        assert_eq!(insert_tag("café ", "[laugh]", 6), "café [laugh] ");
    }

    /// Speech is laid where it was asked for, or after the speech that is
    /// already being said there.
    #[test]
    fn a_line_follows_the_speech_already_there() {
        assert_eq!(after_speech(&[], 2.0, 3.0), 2.0);
        assert_eq!(after_speech(&[(0.0, 2.0)], 2.0, 3.0), 2.0);
        assert_eq!(after_speech(&[(2.0, 5.0)], 2.0, 3.0), 5.0);
        // Not into a gap too short for it.
        assert_eq!(after_speech(&[(2.0, 5.0), (6.0, 8.0)], 2.0, 3.0), 8.0);
        assert_eq!(after_speech(&[(2.0, 5.0), (8.0, 9.0)], 2.0, 3.0), 5.0);
    }

    #[test]
    fn a_voice_name_reads_as_a_person_would_say_it() {
        let _english = crate::i18n::language_lock();
        let (title, detail) = voice_label("af_heart");
        assert_eq!(title, "Heart");
        assert!(detail.contains("American"));
        assert!(detail.contains("female"));
        assert_eq!(voice_label("nova").0, "Nova");
        // The stock Chatterbox voices: a British woman, and a man whose
        // accent goes unsaid.
        let (title, detail) = voice_label("bf_ruth");
        assert_eq!(title, "Ruth");
        assert!(detail.contains("British") && detail.contains("female"));
        let (title, detail) = voice_label("xm_bob");
        assert_eq!(title, "Bob");
        assert!(!detail.contains("·") && detail.contains("male"), "{detail}");
        assert!(voice_label("chatterbox_clone").0.contains("clip"));
        assert!(!voice_label("bf_ruth").1.contains('·'));
    }

    #[test]
    fn the_interface_language_finds_its_voices() {
        let codes = ["en-US", "en-GB", "es", "hi", "it", "pt-BR"];
        assert_eq!(language_for_locale("es", &codes), Some("es"));
        assert_eq!(language_for_locale("en", &codes), Some("en-US"));
        assert_eq!(language_for_locale("en-GB", &codes), Some("en-GB"));
        assert_eq!(language_for_locale("en_gb", &codes), Some("en-GB"));
        assert_eq!(language_for_locale("pt-PT", &codes), Some("pt-BR"));
        assert_eq!(language_for_locale("de", &codes), None);
        assert_eq!(language_for_locale("zh-Hans", &codes), None);
    }
}
