// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Meatika contributors

//! The captions sheet: the tray's Captions tool, as a form and then as a
//! progress report.
//!
//! One switch says what it captions: "Use Sample Voice", on, takes
//! the words from the timeline's sound; off, from a script typed in it.
//! It opens on whenever a clip on the timeline has sound. What is heard is
//! every clip with sound, one after another in the order they play, or one
//! of them, chosen in the sheet: the one clip when a clip with sound is
//! selected or a clip's menu opened the sheet on it, every clip otherwise,
//! since a finished edit is a dozen pieces and nobody means the first.
//! Either way the captions land together on one lane, one undo step.
//! The transcriber runs on a worker and reports as
//! [`CaptionsMsg::Progress`], ending as [`CaptionsMsg::Finished`].
//!
//! The sheet also reads a SubRip file in as captions, with the same look,
//! and writes the timeline's captions out as one.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use meatika_core::Halt;
use meatika_doc::commands::ItemPatch;
use meatika_doc::commands::{CaptionEdit, Command, Cue};
use meatika_doc::model::{CaptionLook, Content, ItemId, LaneId, Title};
use meatika_host::captions::{
    CAPTION_OFFSETS, CAPTION_SIZES, CaptionRow, Heard, HeardWord, caption_rows, heard_cues,
    place_captions,
};

use crate::doc_view::{self, Kind};
use crate::srt;
use meatika_host::caption_styles::CaptionPackage;
use meatika_host::captions::Layout;
use meatika_host::spacing::spaced;
use meatika_speech::JobStage;
use meatika_speech::transcribe::Segment;

use crate::host::{on_ui_in_project, spawn_long_in_project};
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::caption_layout::{Measured, heard_of, laid, set_out};
use crate::panes::pace::{Pace, Stage, Timings};
use crate::panes::settings::installed;
use crate::studio::Studio;
use crate::ui::{CaptionRowData, CaptionsSheetData};

/// A rough speaking rate, for a script's timing and the speech sheet's
/// estimate.
pub const CHARS_PER_SECOND: f32 = 14.0;

/// Everything that can happen to the captions sheet.
#[derive(Clone, Debug)]
pub enum CaptionsMsg {
    /// The tray's Captions tool: the selected clip's voice when it has
    /// sound, the script otherwise.
    Open,
    /// A clip's menu: the sheet on that clip's voice.
    OpenOnClip(String),
    Close,
    /// The library's Captions page came into view, or left it: a desk's
    /// home for what the phone's sheet shows.
    Shown(bool),
    /// The "Use Sample Voice" switch.
    VoiceToggled(bool),
    /// Row in the list of clips with sound.
    SourceChanged(i32),
    TextEdited(String),
    /// The "Confirmed spelling" box: names, brands and numbers as they are
    /// to be written.
    SpellingEdited(String),
    ModelChanged(i32),
    /// Row in the language list: 0 is "Auto-detect", then
    /// [`meatika_speech::transcribe::LANGUAGES`] in its order.
    LanguageChanged(i32),
    /// Run the pass the sheet describes.
    Begin,
    /// Captions of the track the Captions page shows, in place of any it
    /// has.
    BeginTrack,
    Cancel,
    /// The transcriber's worker reporting the stage it is in.
    Progress(JobStage),
    /// The transcriber's worker is done: what was said, or why not.
    Finished(Result<Vec<Segment>, Halt>),
    /// Asks for a SubRip file to read in.
    ImportSrt,
    /// The SubRip file chosen: its cues as captions.
    ImportSrtFrom(PathBuf),
    /// Asks where to write the captions as SubRip.
    ExportSrt,
    /// Where they go.
    ExportSrtTo(PathBuf),
    /// A row of the caption list clicked: with `range`, every row from the
    /// last one clicked; with `toggle`, the row added or taken out.
    ListClicked {
        /// The row.
        index: usize,
        /// Shift was held.
        range: bool,
        /// Ctrl or Cmd was held.
        toggle: bool,
    },
    /// A row's words taken up to type in: the playhead to its start.
    ListFocused(usize),
    /// A caption's words, edited in its row.
    ListText {
        /// The caption.
        item: ItemId,
        /// Its words.
        text: String,
    },
    /// Find and replace over every caption.
    ListReplace {
        /// What to find.
        find: String,
        /// What to put in its place.
        with: String,
        /// Upper and lower case told apart.
        match_case: bool,
        /// Only whole words.
        whole_word: bool,
    },
    /// The row holding the caret cut in two before the word the caret is
    /// in, the caret a byte offset into its words.
    ListSplit {
        /// The row.
        index: usize,
        /// The caret.
        caret: usize,
    },
    /// The selected captions joined, or the one holding the caret with the
    /// next.
    ListMerge {
        /// The row holding the caret, if one does.
        caret_row: Option<usize>,
    },
    /// The selected captions taken away.
    ListDelete,
    /// The selected captions moved by this many seconds.
    ListNudge(f64),
    /// The word at the caret marked as a keyword, or not.
    ListKeyword {
        /// The row.
        index: usize,
        /// The caret.
        caret: usize,
    },
    /// A style's card clicked: the style captions are set in from now on,
    /// and the captions there are restyled in it.
    StylePicked(String),
    /// A tab over the styles: which group the grid shows.
    GroupChanged(i32),
    /// "Apply to all captions" turned on or off.
    ApplyAllToggled(bool),
    /// How the spoken word stands out on the selected caption's lane.
    Highlight(HighlightEdit),
    /// The player's captions button: every caption lane shown, or hidden.
    ToggleShown,
    /// A caption lane's header menu, by the lane's row: "style" and
    /// "translate" choose its captions and turn to the Captions page,
    /// "export" and "import" are the subtitle file's two ways.
    TrackAction(i32, String),
    /// Every caption of a lane translated into the language at this row
    /// of [`TRANSLATE_LANGUAGES`].
    Translate(i32),
    /// The captions' switch, on a caption header or the timeline's bar:
    /// every caption lane shown or hidden, or with none yet, captions
    /// heard in every clip with sound.
    MenuToggle,
    /// The captions' menu, by the caption lane's row (-1 for every caption
    /// lane): a featured style picked.
    MenuPick(i32, String),
    /// "Browse all presets": the styles, in the inspector's Preset tab.
    MenuBrowse(i32),
    /// "Edit caption text": the lane's captions, in the Content tab.
    MenuEditText(i32),
    /// The lane's captions translated into the language at this row.
    MenuTranslate(i32, i32),
    /// "Emphasize keywords": each caption's word that carries it marked.
    MenuEmphasize(i32),
    /// The lane's captions heard again, in the lane with sound at this row
    /// of [`sound_lanes`].
    MenuSource(i32, i32),
    /// The caption list searched.
    Query(String),
    /// One caption taken away from its row's bin.
    RowDelete(ItemId),
    /// The Content tab's Segmentation: 0 auto, 1 phrase, 2 word.
    Segment(i32),
    /// How many words a line of every caption holds; 0 as many as fit.
    /// Captions made later take it too.
    WordsPerLine(i32),
    /// How many lines a caption has at once.
    Lines(i32),
    /// The styles in their English faces, or their Khmer ones.
    LatinToggled(bool),
    /// A style's card dropped on the timeline, where and for how long.
    StyleDropped {
        /// The style.
        id: String,
        /// Where it was dropped, in seconds.
        start: f64,
        /// How long a caption added there is.
        seconds: f64,
    },
    /// A space put between the words of a language that writes none.
    SpaceWords,
    /// The Content tab's Punctuation: false keeps it, true takes it out.
    StripPunctuation,
    /// The Content tab's Capitalization: upper case, or as written.
    Upper(bool),
    /// The transcript on the Captions page.
    Transcript(crate::panes::transcript::TranscriptMsg),
    /// The translation back: the lane, the language, and each caption's
    /// words in it, in the lane's order.
    Translated(LaneId, i32, Result<Vec<String>, String>),
}

/// The languages captions translate into: the code the translator knows
/// them by, and their name in their own words.
pub const TRANSLATE_LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("km", "ខ្មែរ"),
    ("zh-CN", "中文（简体）"),
    ("zh-TW", "中文（繁體）"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("th", "ไทย"),
    ("vi", "Tiếng Việt"),
    ("lo", "ລາວ"),
    ("id", "Bahasa Indonesia"),
    ("ms", "Bahasa Melayu"),
    ("tl", "Filipino"),
    ("hi", "हिन्दी"),
    ("ar", "العربية"),
    ("es", "Español"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("it", "Italiano"),
    ("pt", "Português"),
    ("ru", "Русский"),
    ("tr", "Türkçe"),
];

/// `texts` in the language `code`, through the account's translator: all
/// in one request, a line each, and one by one when the lines come back
/// another number.
fn translate_all(
    api: &meatika_host::cloud::Api,
    code: &str,
    texts: &[String],
) -> Result<Vec<String>, String> {
    use meatika_host::cloud::Failure;
    let ask = |text: &str| -> Result<String, String> {
        let body = serde_json::json!({ "text": text, "target_lang": code }).to_string();
        let answer = api
            .post_json("translate/google-translate", &body)
            .map_err(|failure| match failure {
                Failure::SignedOut => t("captions.signInToTranslate"),
                Failure::Refused {
                    message: Some(message),
                    ..
                } => message,
                Failure::Unreached(_) => t("account.unreachable"),
                other => {
                    log::info!("captions: translating: {other}");
                    t("captions.translateFailed")
                }
            })?;
        serde_json::from_str::<serde_json::Value>(&answer)
            .ok()
            .and_then(|v| {
                v.get("translated_text")
                    .and_then(|t| t.as_str())
                    .map(str::to_owned)
            })
            .ok_or_else(|| t("captions.translateFailed"))
    };
    let lines: Vec<String> = texts.iter().map(|text| text.replace('\n', " ")).collect();
    if let Ok(all) = ask(&lines.join("\n")) {
        let back: Vec<String> = all.lines().map(str::trim).map(str::to_owned).collect();
        if back.len() == lines.len() {
            return Ok(back);
        }
    }
    lines.iter().map(|line| ask(line)).collect()
}

/// A lane with sound, as the captions' menu offers it to be heard in.
pub struct SoundLane {
    pub id: LaneId,
    /// "A1", or "V1" for a lane whose clips have pictures too.
    pub tag: String,
    /// What is on it: its first clip's file.
    pub name: String,
}

/// What is on a lane, for its tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaneKind {
    Captions,
    Picture,
    Sound,
    Empty,
    /// Empty now, and one for pictures before.
    WasPicture,
}

/// Every lane's tag, top lane first, as the headers show them: caption
/// lanes "C1", "C2"; lanes with pictures "V1"; lanes of sound alone "A1".
/// An empty lane is tagged by where it is, so no track is without a name:
/// under the pictures it is one for sound, else one for pictures; on an
/// empty timeline the lowest is for sound. One whose last picture has gone
/// stays one for pictures while it is over the sounds.
pub fn lane_tags(studio: &Studio) -> Vec<(LaneId, String)> {
    let mut held = studio.lanes.held.borrow_mut();
    let doc = studio.doc();
    let (ids, kinds): (Vec<LaneId>, Vec<LaneKind>) = doc_view::lanes(doc)
        .into_iter()
        .rev()
        .filter_map(|id| Some((id, doc_view::lane(doc, id)?)))
        .map(|(id, lane)| {
            let mut on = doc_view::on_lane(doc, id).peekable();
            let kind = if lane.captions.is_some() {
                LaneKind::Captions
            } else if on.peek().is_none() {
                match held.get(&id) {
                    Some(true) => LaneKind::WasPicture,
                    _ => LaneKind::Empty,
                }
            } else if on
                .any(|(_, clip)| !matches!(studio.kind(clip), Kind::Audio | Kind::SoundLayer))
            {
                LaneKind::Picture
            } else {
                LaneKind::Sound
            };
            match kind {
                LaneKind::Picture => _ = held.insert(id, true),
                LaneKind::Sound => _ = held.insert(id, false),
                _ => {}
            }
            (id, kind)
        })
        .unzip();
    ids.into_iter().zip(tags_of(&kinds)).collect()
}

/// The tags of lanes holding `kinds`, top first. Pictures are counted up
/// from the lowest, which is the main one; captions and sound down from
/// the highest.
fn tags_of(kinds: &[LaneKind]) -> Vec<String> {
    let lowest_picture = kinds.iter().rposition(|kind| *kind == LaneKind::Picture);
    let first_sound = kinds.iter().position(|kind| *kind == LaneKind::Sound);
    let letters: Vec<char> = kinds
        .iter()
        .enumerate()
        .map(|(row, kind)| match kind {
            LaneKind::Captions => 'C',
            LaneKind::Picture => 'V',
            LaneKind::Sound => 'A',
            LaneKind::WasPicture if first_sound.is_none_or(|sound| row < sound) => 'V',
            LaneKind::Empty | LaneKind::WasPicture => match (lowest_picture, first_sound) {
                (Some(picture), _) if row > picture => 'A',
                (None, Some(sound)) if row > sound => 'A',
                // A new timeline's lowest is kept for sound.
                (None, None) if row > 0 && row + 1 == kinds.len() => 'A',
                _ => 'V',
            },
        })
        .collect();
    let mut left = letters.iter().filter(|letter| **letter == 'V').count();
    let (mut c, mut a) = (0, 0);
    letters
        .iter()
        .map(|letter| {
            let number = match letter {
                'V' => {
                    left -= 1;
                    left + 1
                }
                'C' => {
                    c += 1;
                    c
                }
                _ => {
                    a += 1;
                    a
                }
            };
            format!("{letter}{number}")
        })
        .collect()
}

/// The lanes that hold a clip with sound, top first, with their tags.
pub fn sound_lanes(studio: &Studio) -> Vec<SoundLane> {
    let doc = studio.doc();
    lane_tags(studio)
        .into_iter()
        .filter(|(_, tag)| !tag.starts_with('C'))
        .filter_map(|(id, tag)| {
            let (_, clip) =
                doc_view::on_lane(doc, id).find(|(_, clip)| studio.clip_has_sound(clip))?;
            let name =
                doc_view::media_of(doc, clip).map_or(clip.name.clone(), |media| media.name.clone());
            Some(SoundLane { id, tag, name })
        })
        .collect()
}

/// The lane a caption lane's captions were heard in: its first caption
/// heard in a clip, that clip's lane.
pub fn heard_lane(studio: &Studio, captions: LaneId) -> Option<LaneId> {
    let doc = studio.doc();
    doc_view::on_lane(doc, captions)
        .find_map(|(_, item)| item.heard.as_ref())
        .and_then(|heard| doc.items.get(heard.clip))
        .map(|clip| clip.lane)
}

/// The timeline's caption lanes, and whether every one of them is shown.
pub fn caption_lanes(studio: &Studio) -> (Vec<LaneId>, bool) {
    let mut lanes: Vec<LaneId> = Vec::new();
    for row in list_rows(studio) {
        if !lanes.contains(&row.lane) {
            lanes.push(row.lane);
        }
    }
    let doc = studio.doc();
    let shown = lanes
        .iter()
        .all(|lane| doc.lanes.get(*lane).is_some_and(|l| l.visible));
    (lanes, shown)
}

/// A change to how the spoken word stands out, on every caption of the
/// selected caption's lane.
#[derive(Clone, Copy, Debug)]
pub enum HighlightEdit {
    ColorOn(bool),
    Color(meatika_doc::model::Color),
    BoxOn(bool),
    Box(meatika_doc::model::Color),
    /// 0 at once, then pop, bounce, rise, fade.
    Motion(i32),
    Scale(f64),
    /// 0 shown, 1 dimmed, 2 hidden until said.
    Upcoming(i32),
}

/// How the spoken word stands out on the lane of the one caption selected,
/// for the Text tab: the lane and its look, if a caption is selected.
pub fn highlight_lane(studio: &Studio) -> Option<(LaneId, CaptionLook)> {
    let doc = studio.doc();
    let item = doc
        .items
        .get(doc_view::parse::<ItemId>(&studio.sole_selection()?)?)?;
    let look = doc.lanes.get(item.lane)?.captions.clone()?;
    Some((item.lane, look))
}

/// `looks` changed as `edit` says.
pub fn highlighted(
    mut looks: meatika_doc::model::WordLooks,
    edit: HighlightEdit,
) -> meatika_doc::model::WordLooks {
    use meatika_doc::model::{Color, WordMotion, WordMotionKind};
    const YELLOW: Color = Color {
        r: 0xff,
        g: 0xd6,
        b: 0x0a,
        a: 0xff,
    };
    const VIOLET: Color = Color {
        r: 0x8b,
        g: 0x5c,
        b: 0xf6,
        a: 0xff,
    };
    match edit {
        HighlightEdit::ColorOn(on) => looks.spoken.color = on.then_some(YELLOW),
        HighlightEdit::Color(color) => looks.spoken.color = Some(color),
        HighlightEdit::BoxOn(on) => looks.spoken.plate = on.then_some(VIOLET),
        HighlightEdit::Box(color) => looks.spoken.plate = Some(color),
        HighlightEdit::Motion(index) => {
            let seconds = looks.motion.as_ref().map_or(0.15, |motion| motion.seconds);
            looks.motion = match index {
                1 => Some(WordMotionKind::Pop),
                2 => Some(WordMotionKind::Bounce),
                3 => Some(WordMotionKind::Rise),
                4 => Some(WordMotionKind::Fade),
                _ => None,
            }
            .map(|kind| WordMotion { kind, seconds });
        }
        HighlightEdit::Scale(scale) => {
            looks.spoken.scale = (scale > 1.001).then_some(scale.clamp(1.0, 2.0));
        }
        HighlightEdit::Upcoming(index) => {
            looks.upcoming.opacity = match index {
                1 => Some(0.4),
                2 => Some(0.0),
                _ => None,
            };
        }
    }
    looks
}

/// The clip a transcription is running over, as the finished segments
/// need it: where it starts on the timeline and how fast it plays.
#[derive(Clone, Debug)]
struct Subject {
    /// The clip, which the captions are heard in.
    clip: Option<ItemId>,
    start: f64,
    speed: f64,
    /// The transcriber model, and the thirty-second windows whisper reads
    /// the sound in: what the run's timing is kept by.
    model: String,
    windows: f32,
}

/// Seconds whisper takes over one thirty-second window, per megabyte of
/// model, before a run on the model has been timed: about a second for
/// base and ten for medium on eight cores of a recent CPU.
const WINDOW_SECONDS_PER_MB: f32 = 1.0 / 160.0;
/// Seconds the fast model takes over thirty seconds of speech, before a
/// run has timed it: measured at 0.7 on an M5's CPU, and kept generous
/// for older machines.
const FAST_WINDOW_SECONDS: f32 = 1.5;

/// Seconds the account's Khmer recogniser takes over thirty seconds of
/// sound, upload and queue included, until a run has measured it.
const KHMER_WINDOW_SECONDS: f32 = 4.0;

/// The captions sheet's state.
#[derive(Default)]
pub struct CaptionsPane {
    /// The sheet is up: a phone's, or a window too narrow for the library.
    pub open: bool,
    /// What the caption list is searched for.
    pub query: String,
    /// The words heard, read and cut as text.
    pub transcript: crate::panes::transcript::Transcript,
    /// The captions' inspector tab the menu asked for (0 Preset, 1 Style,
    /// 2 Content), taken on the next publish.
    pub tab_request: std::cell::Cell<Option<i32>>,
    /// The library's Captions page is up, on a desk.
    pub shown: bool,
    /// "Use Sample Voice": the words come from [`Self::clip`]'s sound
    /// when on, from [`Self::text`] when off.
    pub from_voice: bool,
    /// The clip whose voice is transcribed: one with sound, chosen from the
    /// timeline's. Kept while the switch is off, so turning it back on
    /// returns to the same clip. The panel floats over a live editor, so
    /// a clip with sound selected since is the one shown and run instead;
    /// see [`Self::subject_clip`].
    pub clip: Option<String>,
    /// The sole selection when [`Self::clip`] was chosen - opened on, or
    /// picked from the list - so a later selection can be told from it.
    chosen_with: Option<String>,
    /// The list's first row is chosen: every clip with sound. It is offered
    /// when the timeline has more than one, and a clip with sound selected
    /// since is still the one meant; see [`Self::every_now`].
    pub every: bool,
    /// The script's words.
    pub text: String,
    /// Row in the installed transcriber list.
    pub model: usize,
    /// The language the voice speaks, by whisper's code; `None` is
    /// whisper's to hear. Remembered across runs as
    /// `Preferences::caption_language`, so a person who captions in
    /// Indonesian says so once. An English-only model ignores it.
    pub language: Option<String>,
    pub running: bool,
    /// How far the running transcription looks.
    pub pace: Pace,
    /// Why the last run failed, when it did.
    pub message: String,
    /// The clip under the running transcription.
    subject: Option<Subject>,
    /// The clips a run over several has still to hear, in the order they
    /// play.
    queue: VecDeque<String>,
    /// What the run has heard so far. Laid on the timeline together when
    /// its last clip is done, so a run over twelve clips is one lane and
    /// one undo step, as a run over one is.
    cues: Vec<Cue>,
    /// The caption lane whose captions this run's take the place of, when
    /// they are heard again from another source.
    replacing: Option<LaneId>,
    /// The run's clips: how many, how many are finished, and how many of
    /// those could not be heard.
    total: usize,
    done: usize,
    missed: usize,
    /// The thirty-second windows in the run's clips, all of them and those
    /// in the clips finished: where one clip's bar sits in the run's.
    windows_all: f32,
    windows_done: f32,
    /// How long each model took this session, for the next run's bar.
    timings: Timings,
    /// The caption styles' cards as painted, by style id and language:
    /// painted once, and the same card handed to every publish after, so
    /// the grid is not rebuilt each time.
    pub cards: std::cell::RefCell<std::collections::HashMap<String, crate::ui::CaptionStyleCard>>,
    /// More of the cards are to be drawn: a publish for them is asked for.
    pub cards_coming: std::cell::Cell<bool>,
    /// The captions selected in the caption list.
    list_selected: Vec<ItemId>,
    /// The row last clicked in it, which a Shift-click selects from.
    list_anchor: Option<usize>,
    /// The caption styles' group the grid shows: 0 all, 1 featured, 2
    /// regular, 3 dynamic, 4 the user's own.
    pub group: i32,
    /// A style picked restyles only the captions selected, not all.
    pub selected_only: bool,
    /// A translation is on its way.
    pub translating: bool,
    /// Words whose spelling the person confirmed (names, brands, numbers),
    /// up to 500 characters: whisper is told them, and every caption
    /// heard spells them so.
    pub spelling: String,
}

/// The most of "Confirmed spelling" kept, as ChatCut has it.
pub const SPELLING_MAX: usize = 500;

/// The confirmed words, one per comma or line.
fn spelling_terms(spelling: &str) -> Vec<&str> {
    spelling
        .split([',', '\n', ';'])
        .map(str::trim)
        .filter(|term| !term.is_empty())
        .collect()
}

/// Every word heard that is a confirmed word but for its letters' case,
/// spelled as confirmed; a confirmed phrase, in each caption's line.
fn confirm_spelling(segments: &mut [Segment], spelling: &str) {
    let terms = spelling_terms(spelling);
    if terms.is_empty() {
        return;
    }
    let bare = |word: &str| -> (usize, usize) {
        let start = word.len()
            - word
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .len();
        let end = word.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
        (start, end.max(start))
    };
    for segment in segments {
        for word in &mut segment.words {
            let (start, end) = bare(&word.text);
            if let Some(term) = terms
                .iter()
                .find(|term| term.to_lowercase() == word.text[start..end].to_lowercase())
            {
                word.text = format!("{}{term}{}", &word.text[..start], &word.text[end..]);
            }
        }
        for term in &terms {
            let lower = segment.text.to_lowercase();
            let wanted = term.to_lowercase();
            if wanted.len() != term.len() || lower.len() != segment.text.len() {
                continue;
            }
            let mut at = 0;
            while let Some(found) = lower[at..].find(&wanted) {
                let from = at + found;
                let to = from + wanted.len();
                let edge = |i: usize| -> bool {
                    segment.text[..i]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !c.is_alphanumeric())
                };
                let after = segment.text[to..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric());
                if edge(from) && after {
                    segment.text.replace_range(from..to, term);
                }
                at = to;
            }
        }
    }
}

/// Whether `style` is in the grid's `group`.
pub fn in_group(style: &meatika_host::caption_styles::CaptionPackage, group: i32) -> bool {
    let animated = style
        .look
        .word_looks
        .as_ref()
        .is_some_and(|looks| looks.motion.is_some() || looks.variety.is_some())
        || style.motion != meatika_doc::model::Motion::default();
    let words = style.layout.words_per_line;
    // Every style, where the grid opens; Featured, Regular, Dynamic and the
    // person's own; then by how much is on the screen at once.
    match group {
        1 => style.featured,
        2 => style.builtin && !animated,
        3 => style.builtin && animated,
        4 => !style.builtin,
        5 => words == Some(1),
        6 => words != Some(1) && style.layout.lines == 1,
        7 => style.layout.lines >= 2,
        _ => true,
    }
}

impl CaptionsPane {
    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: CaptionsMsg, studio: &mut Studio) {
        match msg {
            // A run in progress is shown as it is, however the panel is
            // asked for again: closing it never stopped the run.
            CaptionsMsg::Open | CaptionsMsg::OpenOnClip(_) if self.running => {
                self.open = true;
                self.show_in_library(studio);
            }
            CaptionsMsg::Open => {
                let selected = studio.sole_selection();
                self.open_on(studio, selected, false);
                self.show_in_library(studio);
            }
            CaptionsMsg::OpenOnClip(id) => {
                self.open_on(studio, Some(id), true);
                // Asked for on a clip, captions are to be made of it.
                if let Some(id) = &self.clip {
                    self.transcript.show_sound_of(studio, id);
                }
                self.show_in_library(studio);
            }
            CaptionsMsg::Close => self.open = false,
            CaptionsMsg::Shown(shown) => {
                // First shown with nothing asked for yet: the panel as the
                // tray's button would set it up, without the sheet.
                if shown
                    && !self.shown
                    && !self.open
                    && !self.running
                    && self.clip.is_none()
                    && self.text.is_empty()
                {
                    let selected = studio.sole_selection();
                    self.open_on(studio, selected, false);
                    self.open = false;
                }
                self.shown = shown;
            }
            CaptionsMsg::VoiceToggled(on) => {
                self.from_voice = on;
                self.message.clear();
                let sources = sources(studio);
                if on
                    && !self
                        .clip
                        .as_ref()
                        .is_some_and(|id| sources.iter().any(|s| &s.id == id))
                {
                    self.clip = sources.first().map(|source| source.id.clone());
                    self.chosen_with = studio.sole_selection();
                }
            }
            CaptionsMsg::SourceChanged(index) => {
                let sources = sources(studio);
                let first = every_row(sources.len());
                let Ok(index) = usize::try_from(index) else {
                    return;
                };
                if index < first {
                    self.every = true;
                } else if let Some(source) = sources.into_iter().nth(index - first) {
                    self.every = false;
                    self.clip = Some(source.id);
                } else {
                    return;
                }
                self.chosen_with = studio.sole_selection();
                self.message.clear();
            }
            CaptionsMsg::TextEdited(text) => self.text = text,
            CaptionsMsg::ModelChanged(index) => {
                self.model = index.max(0) as usize;
                // The one in use from here on, as Settings has it.
                let id = installed(&studio.settings.transcribers)
                    .get(self.model)
                    .map(|model| model.id.clone());
                if let Some(id) = id {
                    for model in &mut studio.settings.transcribers {
                        model.active = model.id == id;
                    }
                    studio.prefs.transcriber_model = Some(id);
                    studio.prefs.save(&studio.host.dirs);
                }
            }
            CaptionsMsg::LanguageChanged(index) => {
                self.language = language_at(index);
                studio.prefs.caption_language = self.language.clone();
                studio.prefs.save(&studio.host.dirs);
            }
            CaptionsMsg::Begin => {
                if self.from_voice {
                    self.run_sound(studio);
                } else {
                    self.run_script(studio);
                }
            }
            CaptionsMsg::BeginTrack => {
                self.from_voice = true;
                let clips = self.transcript.clips(studio);
                self.run_queue(studio, clips.into());
            }
            CaptionsMsg::Cancel => {
                studio.host.transcriber.cancel();
                self.running = false;
                self.queue.clear();
                self.cues.clear();
                self.replacing = None;
                self.open = false;
            }
            CaptionsMsg::Progress(stage) => self.pace.report(stage),
            CaptionsMsg::Finished(result) => {
                let subject = self.subject.take();
                if let (Ok(_), Some(subject)) = (&result, &subject) {
                    self.timings
                        .keep(&subject.model, self.pace.learned(subject.windows));
                }
                let windows = subject.as_ref().map_or(0.0, |subject| subject.windows);
                match result {
                    Ok(mut segments) => {
                        let Some(subject) = subject else {
                            self.running = false;
                            return;
                        };
                        confirm_spelling(&mut segments, &self.spelling);
                        space_segments(&mut segments);
                        // Each caption with its words timed, where they
                        // were heard.
                        let khmer = segments
                            .iter()
                            .any(|segment| meatika_text::is_khmer(&segment.text));
                        let split = Measured::of(
                            studio,
                            &caption_base(studio, khmer).0.unwrap_or_default(),
                            1.0,
                            caption_layout(studio),
                            segments
                                .iter()
                                .flat_map(|segment| &segment.words)
                                .map(|word| word.text.trim()),
                        );
                        let heard: Vec<Heard> = in_split(segments, &split)
                            .into_iter()
                            .map(heard_of)
                            .collect();
                        let cues = heard_cues(&heard, subject.clip, subject.start, subject.speed);
                        log::info!(
                            "captions: heard {} captions in the clip at {:.2} s",
                            cues.len(),
                            subject.start
                        );
                        self.cues.extend(cues);
                    }
                    // Asked for: the sheet is already on its way down, and
                    // what the run had heard goes with it.
                    Err(Halt::Cancelled) => {
                        self.running = false;
                        self.queue.clear();
                        self.cues.clear();
                        self.open = false;
                        return;
                    }
                    // One clip that cannot be heard costs the run that
                    // clip: the others are still wanted.
                    Err(Halt::Failed(error)) => {
                        log::warn!("captions: a clip was not heard: {error}");
                        self.missed += 1;
                        self.message = error;
                    }
                }
                self.done += 1;
                self.windows_done += windows;
                self.advance(studio);
            }
            // Asked with the studio unborrowed, on a turn of its own; see
            // `host::after_dialog`.
            CaptionsMsg::ImportSrt => crate::host::pick_files_then(
                t("captions.importSrt"),
                Some((t("captions.subtitleFiles"), &meatika_host::srt::EXTENSIONS)),
                |studio, _, _, paths| {
                    if let Some(path) = paths.into_iter().next() {
                        studio.handle(Msg::Captions(CaptionsMsg::ImportSrtFrom(path)));
                    }
                },
            ),
            CaptionsMsg::ImportSrtFrom(path) => self.import_srt(studio, &path),
            CaptionsMsg::SpellingEdited(text) => {
                self.spelling = text.chars().take(SPELLING_MAX).collect();
            }
            CaptionsMsg::TrackAction(row, action) => match action.as_str() {
                "export" => self.ask_export_srt(studio),
                "import" => self.update(CaptionsMsg::ImportSrt, studio),
                _ => {
                    if let Some(lane) = studio.row_track(row) {
                        studio.selection = doc_view::on_lane(studio.doc(), lane)
                            .map(|(id, _)| id.to_string())
                            .collect();
                    }
                    self.show_in_library(studio);
                }
            },
            CaptionsMsg::ExportSrt => self.ask_export_srt(studio),
            CaptionsMsg::ExportSrtTo(path) => self.export_srt(studio, &path),
            CaptionsMsg::ListClicked {
                index,
                range,
                toggle,
            } => self.list_click(studio, index, range, toggle),
            CaptionsMsg::ListFocused(index) => {
                if let Some(row) = list_rows(studio).into_iter().nth(index) {
                    studio.seek(row.start as f32);
                }
            }
            CaptionsMsg::ListText { item, text } => {
                if let Some(row) = list_rows(studio).into_iter().find(|row| row.id == item) {
                    if text.trim().is_empty() {
                        edit_captions(studio, vec![CaptionEdit::Delete { items: vec![item] }]);
                    } else if text.trim() != flat(&row.text) {
                        let text = with_breaks(&row.text, text.trim());
                        edit_captions(studio, vec![CaptionEdit::SetText { item, text }]);
                    }
                }
            }
            CaptionsMsg::ListReplace {
                find,
                with,
                match_case,
                whole_word,
            } => {
                let count: usize = list_rows(studio)
                    .iter()
                    .map(|row| {
                        meatika_doc::commands::caption_matches(
                            &row.text, &find, match_case, whole_word,
                        )
                        .len()
                    })
                    .sum();
                if count == 0 {
                    studio.notify(&t("captions.nothingMatched"), false);
                    return;
                }
                edit_captions(
                    studio,
                    vec![CaptionEdit::Replace {
                        find,
                        with,
                        match_case,
                        whole_word,
                        lane: None,
                    }],
                );
                studio.notify(&tf("captions.replacedCount", &[&count]), false);
            }
            CaptionsMsg::ListSplit { index, caret } => {
                if let Some(row) = list_rows(studio).into_iter().nth(index)
                    && let Some(word) = word_at(&row.text, caret)
                    && word > 0
                {
                    edit_captions(
                        studio,
                        vec![CaptionEdit::Split {
                            item: row.id,
                            at_word: word,
                        }],
                    );
                }
            }
            CaptionsMsg::ListMerge { caret_row } => {
                let rows = list_rows(studio);
                let chosen: Vec<&CaptionRow> = rows
                    .iter()
                    .filter(|row| self.list_selected.contains(&row.id))
                    .collect();
                let edits: Vec<CaptionEdit> = match chosen.as_slice() {
                    [first, rest @ ..] if !rest.is_empty() => rest
                        .iter()
                        .map(|_| CaptionEdit::Merge { item: first.id })
                        .collect(),
                    [only] => vec![CaptionEdit::Merge { item: only.id }],
                    _ => caret_row
                        .and_then(|index| rows.get(index))
                        .map(|row| vec![CaptionEdit::Merge { item: row.id }])
                        .unwrap_or_default(),
                };
                if !edits.is_empty() {
                    edit_captions(studio, edits);
                }
            }
            CaptionsMsg::ListDelete => {
                let items = self.chosen(studio);
                if !items.is_empty() {
                    edit_captions(studio, vec![CaptionEdit::Delete { items }]);
                    self.list_selected.clear();
                }
            }
            CaptionsMsg::StylePicked(id) => {
                if self.selected_only {
                    // Some captions' own: how the rest are laid stays.
                    studio.prefs.caption_look = Some(id.clone());
                    studio.prefs.save(&studio.host.dirs);
                } else {
                    self.pick(studio, &id);
                }
                self.restyle(studio, &id);
            }
            CaptionsMsg::GroupChanged(group) => self.group = group.clamp(0, 7),
            CaptionsMsg::ApplyAllToggled(on) => self.selected_only = !on,
            CaptionsMsg::Translate(index) => {
                let Some((code, _)) = usize::try_from(index)
                    .ok()
                    .and_then(|i| TRANSLATE_LANGUAGES.get(i))
                else {
                    return;
                };
                let rows = list_rows(studio);
                // The lane of the captions chosen in the list, else the first.
                let chosen = self.chosen(studio);
                let Some(lane) = rows
                    .iter()
                    .find(|row| chosen.contains(&row.id))
                    .or(rows.first())
                    .map(|row| row.lane)
                else {
                    studio.notify(&t("captions.noCaptionsToExport"), true);
                    return;
                };
                let api = meatika_host::cloud::Api::new(&studio.host.dirs);
                if !api.signed_in() {
                    studio.handle(Msg::Account(crate::panes::account::AccountMsg::SignIn));
                    return;
                }
                let texts: Vec<String> = rows
                    .iter()
                    .filter(|row| row.lane == lane)
                    .map(|row| row.text.clone())
                    .collect();
                self.translating = true;
                let code = (*code).to_owned();
                let started = std::thread::Builder::new()
                    .name("meatika translate".into())
                    .spawn(move || {
                        let result = translate_all(&api, &code, &texts);
                        crate::host::on_ui(move |studio, _, _| {
                            studio.handle(Msg::Captions(CaptionsMsg::Translated(
                                lane, index, result,
                            )));
                        });
                    });
                if started.is_err() {
                    self.translating = false;
                }
            }
            CaptionsMsg::Translated(lane, index, result) => {
                self.translating = false;
                let texts = match result {
                    Ok(texts) => texts,
                    Err(message) => {
                        studio.notify(&message, true);
                        return;
                    }
                };
                let rows: Vec<CaptionRow> = list_rows(studio)
                    .into_iter()
                    .filter(|row| row.lane == lane)
                    .collect();
                let doc = studio.doc();
                let Some(look) = doc.lanes.get(lane).and_then(|l| l.captions.clone()) else {
                    return;
                };
                if rows.len() != texts.len() {
                    // The captions changed while they were away.
                    studio.notify(&t("captions.translateFailed"), true);
                    return;
                }
                let cues: Vec<Cue> = rows
                    .iter()
                    .zip(texts)
                    .filter_map(|(row, words)| {
                        let start = meatika_doc::Tick::from_display_seconds(row.start)?;
                        let end = meatika_doc::Tick::from_display_seconds(row.end)?;
                        Some(Cue {
                            start,
                            len: (end - start).to_len()?,
                            words: spaced(&words),
                            times: Vec::new(),
                            heard: None,
                        })
                    })
                    .collect();
                // Over the captions they translate, so both read at once.
                let mut look = look;
                look.offset_y = (look.offset_y - 0.12).clamp(-0.45, 0.45);
                let name = TRANSLATE_LANGUAGES
                    .get(usize::try_from(index).unwrap_or(0))
                    .map_or("", |(_, name)| name);
                if let Some(command) = meatika_host::captions::place_captions_look(cues, look) {
                    studio.apply(command);
                    studio.notify(&tf("captions.translatedInto", &[&name]), false);
                }
            }
            CaptionsMsg::MenuToggle => {
                if caption_lanes(studio).0.is_empty() {
                    let all: Vec<String> = sources(studio)
                        .into_iter()
                        .map(|source| source.id)
                        .collect();
                    if all.is_empty() {
                        // Nothing to hear: the Captions page, for a script.
                        let selected = studio.sole_selection();
                        self.open_on(studio, selected, false);
                        self.show_in_library(studio);
                    } else {
                        self.hear(studio, all);
                    }
                } else {
                    self.update(CaptionsMsg::ToggleShown, studio);
                }
            }
            CaptionsMsg::MenuPick(row, id) => match menu_lane(studio, row) {
                Some(lane) => {
                    self.pick(studio, &id);
                    self.restyle_lanes(studio, &id, vec![lane]);
                }
                None => {
                    let selected_only = std::mem::replace(&mut self.selected_only, false);
                    self.update(CaptionsMsg::StylePicked(id), studio);
                    self.selected_only = selected_only;
                }
            },
            CaptionsMsg::MenuBrowse(row) => {
                self.focus_lane(studio, row);
                self.tab_request.set(Some(0));
                self.show_in_library(studio);
            }
            CaptionsMsg::MenuEditText(row) => {
                self.focus_lane(studio, row);
                self.tab_request.set(Some(2));
                self.show_in_library(studio);
            }
            CaptionsMsg::MenuTranslate(row, language) => {
                self.focus_lane(studio, row);
                self.update(CaptionsMsg::Translate(language), studio);
            }
            CaptionsMsg::MenuEmphasize(row) => {
                let lane = menu_lane(studio, row);
                let edits: Vec<CaptionEdit> = list_rows(studio)
                    .into_iter()
                    .filter(|r| lane.is_none_or(|lane| r.lane == lane))
                    .filter_map(|r| {
                        let word = keyword_of(&r.text)?;
                        (!r.words.get(word).is_some_and(|w| w.keyword)).then_some(
                            CaptionEdit::SetKeyword {
                                item: r.id,
                                word,
                                on: true,
                            },
                        )
                    })
                    .collect();
                let count = edits.len();
                if count == 0 {
                    studio.notify(&t("captionMenu.noKeywords"), false);
                } else {
                    edit_captions(studio, edits);
                    studio.notify(&tf("captionMenu.emphasized", &[&count]), false);
                }
            }
            CaptionsMsg::MenuSource(row, index) => {
                let Some(lane) =
                    menu_lane(studio, row).or_else(|| caption_lanes(studio).0.first().copied())
                else {
                    return;
                };
                let Some(sound) = sound_lanes(studio).into_iter().nth(index.max(0) as usize) else {
                    return;
                };
                if heard_lane(studio, lane) == Some(sound.id) {
                    return;
                }
                let doc = studio.doc();
                let ids: Vec<String> = doc_view::on_lane(doc, sound.id)
                    .filter(|(_, clip)| studio.clip_has_sound(clip))
                    .map(|(id, _)| id.to_string())
                    .collect();
                // The captions there stay until the new ones are heard.
                self.hear(studio, ids);
                if self.running {
                    self.replacing = Some(lane);
                }
            }
            CaptionsMsg::Query(text) => self.query = text,
            CaptionsMsg::RowDelete(item) => {
                self.list_selected.retain(|id| *id != item);
                edit_captions(studio, vec![CaptionEdit::Delete { items: vec![item] }]);
            }
            CaptionsMsg::Segment(mode) => self.segment(studio, mode),
            CaptionsMsg::WordsPerLine(words) => {
                studio.prefs.caption_words_per_line = Some(words.clamp(0, 12) as u32);
                studio.prefs.save(&studio.host.dirs);
                Self::lay_again(studio, words > 0);
            }
            CaptionsMsg::Lines(lines) => {
                studio.prefs.caption_lines = Some(lines.clamp(1, 3) as u32);
                studio.prefs.save(&studio.host.dirs);
                Self::lay_again(studio, false);
            }
            CaptionsMsg::LatinToggled(on) => {
                studio.prefs.caption_latin = on;
                studio.prefs.save(&studio.host.dirs);
            }
            CaptionsMsg::StyleDropped { id, start, seconds } => {
                self.style_dropped(studio, &id, start, seconds);
            }
            CaptionsMsg::SpaceWords => {
                let edits: Vec<CaptionEdit> = list_rows(studio)
                    .into_iter()
                    .filter_map(|row| {
                        let text = spaced(&row.text);
                        (text != row.text).then_some(CaptionEdit::SetText { item: row.id, text })
                    })
                    .collect();
                let count = edits.len();
                if count == 0 {
                    studio.notify(&t("captionContent.alreadySpaced"), false);
                } else {
                    edit_captions(studio, edits);
                    studio.notify(&tf("captionContent.spacedCount", &[&count]), false);
                }
            }
            CaptionsMsg::StripPunctuation => {
                let edits: Vec<CaptionEdit> = list_rows(studio)
                    .into_iter()
                    .filter_map(|row| {
                        let text = unpunctuated(&row.text);
                        (!text.trim().is_empty() && text != row.text)
                            .then_some(CaptionEdit::SetText { item: row.id, text })
                    })
                    .collect();
                if !edits.is_empty() {
                    edit_captions(studio, edits);
                }
            }
            CaptionsMsg::Upper(upper) => {
                let doc = studio.doc();
                let commands: Vec<Command> = caption_lanes(studio)
                    .0
                    .into_iter()
                    .filter_map(|lane| {
                        let mut look = doc.lanes.get(lane)?.captions.clone()?;
                        look.title.case = if upper {
                            meatika_doc::model::TextCase::Upper
                        } else {
                            meatika_doc::model::TextCase::Original
                        };
                        Some(Command::SetCaptionLook {
                            lane,
                            look: Some(look),
                        })
                    })
                    .collect();
                if !commands.is_empty() {
                    studio.apply(Command::Batch { commands });
                }
            }
            CaptionsMsg::ToggleShown => {
                let (lanes, shown) = caption_lanes(studio);
                let commands: Vec<Command> = lanes
                    .into_iter()
                    .map(|lane| Command::SetTrackFlag {
                        lane,
                        flag: meatika_doc::commands::LaneFlag::Visible,
                        value: !shown,
                    })
                    .collect();
                if !commands.is_empty() {
                    studio.apply(Command::Batch { commands });
                }
            }
            CaptionsMsg::Transcript(msg) => self.transcript.update(msg, studio),
            CaptionsMsg::Highlight(edit) => {
                if let Some((lane, mut look)) = highlight_lane(studio) {
                    let looks = highlighted(
                        look.title
                            .word_looks
                            .take()
                            .map(|looks| *looks)
                            .unwrap_or_default(),
                        edit,
                    );
                    look.title.word_looks = (!looks.is_plain()).then(|| Box::new(looks));
                    studio.apply(Command::SetCaptionLook {
                        lane,
                        look: Some(look),
                    });
                }
            }
            CaptionsMsg::ListNudge(seconds) => {
                let items = self.chosen(studio);
                if let Some(by) = meatika_doc::TickDur::from_display_seconds(seconds)
                    && !items.is_empty()
                {
                    edit_captions(studio, vec![CaptionEdit::Shift { items, by }]);
                }
            }
            CaptionsMsg::ListKeyword { index, caret } => {
                if let Some(row) = list_rows(studio).into_iter().nth(index)
                    && let Some(word) = word_at(&row.text, caret)
                {
                    let on = !row.words.get(word).is_some_and(|w| w.keyword);
                    edit_captions(
                        studio,
                        vec![CaptionEdit::SetKeyword {
                            item: row.id,
                            word,
                            on,
                        }],
                    );
                }
            }
        }
    }

    /// The captions the list's edits act on: those selected that are still
    /// there.
    /// The captions on the timeline set in the style `id`, as one step:
    /// with "Apply to all" the whole track of the captions selected (every
    /// caption track with none selected), so the captions placed there
    /// later take it too; without, the captions selected -
    /// in the caption list or on the timeline - each on its own.
    fn restyle(&mut self, studio: &mut Studio, id: &str) {
        let Some(style) = meatika_host::caption_styles::find(&studio.host.dirs, id) else {
            return;
        };
        let rows = list_rows(studio);
        if rows.is_empty() {
            return;
        }
        let size = self.look().1;
        let khmer = rows.iter().any(|row| meatika_text::is_khmer(&row.text));
        let style = in_script(studio, style, khmer);
        let title = style.title(size);
        let mut commands = Vec::new();
        if self.selected_only {
            let mut picked = self.chosen(studio);
            for id in &studio.selection {
                if let Some(item) = doc_view::parse::<ItemId>(id)
                    && rows.iter().any(|row| row.id == item)
                    && !picked.contains(&item)
                {
                    picked.push(item);
                }
            }
            let doc = studio.doc();
            for item in picked {
                let Some(Content::Title(own)) = doc.items.get(item).map(|i| &i.content) else {
                    continue;
                };
                let mut look = CaptionLook::of(&title, 0.0);
                look.title.word_spacing = own.word_spacing;
                commands.push(Command::UpdateClip {
                    item,
                    patch: ItemPatch {
                        title: Some(look.title_for(
                            own.content.clone(),
                            Vec::new(),
                            own.words.clone(),
                        )),
                        motion: Some(style.motion.clone()),
                        ..ItemPatch::default()
                    },
                });
            }
        } else {
            // Every caption track; one alone is styled from its own menu on
            // the timeline.
            let mut lanes: Vec<LaneId> = Vec::new();
            for row in &rows {
                if !lanes.contains(&row.lane) {
                    lanes.push(row.lane);
                }
            }
            self.restyle_lanes(studio, id, lanes);
            return;
        }
        match commands.len() {
            0 => {}
            1 => {
                studio.apply(commands.remove(0));
            }
            _ => {
                studio.apply(Command::Batch { commands });
            }
        }
    }

    /// The captions of the lane at a header's row (-1: the first caption
    /// lane) chosen, in the list and on the timeline.
    fn focus_lane(&mut self, studio: &mut Studio, row: i32) {
        let Some(lane) =
            menu_lane(studio, row).or_else(|| caption_lanes(studio).0.first().copied())
        else {
            return;
        };
        let items: Vec<ItemId> = doc_view::on_lane(studio.doc(), lane)
            .map(|(id, _)| id)
            .collect();
        studio.selection = items.iter().map(ToString::to_string).collect();
        self.list_selected = items;
    }

    /// These caption lanes set in the style `id`, as one step: its look,
    /// and its words set out as it sets them - one at a time, a line, two
    /// lines. Where the captions sit, how large they were made and how far
    /// apart their words stand are the person's own, and stay; their width
    /// is the words' again.
    fn restyle_lanes(&mut self, studio: &mut Studio, id: &str, lanes: Vec<LaneId>) {
        let Some(style) = meatika_host::caption_styles::find(&studio.host.dirs, id) else {
            return;
        };
        let rows = list_rows(studio);
        let looks: Vec<(LaneId, CaptionLook)> = lanes
            .into_iter()
            .filter_map(|lane| {
                let held = studio.doc().lanes.get(lane)?.captions.as_ref()?;
                let khmer = rows
                    .iter()
                    .any(|row| row.lane == lane && meatika_text::is_khmer(&row.text));
                let style = in_script(studio, style.clone(), khmer);
                let mut look = CaptionLook::of(&style.title(self.look().1), held.offset_y)
                    .with_motion(style.motion.clone());
                look.title.word_spacing = held.title.word_spacing;
                Some((lane, look))
            })
            .collect();
        let layout = caption_layout(studio);
        set_out(studio, looks, layout);
    }

    /// Every caption lane set out again as the words a line and the lines
    /// asked for have it. So many words a line lets go of the width the
    /// captions were given: the words say how wide they are.
    fn lay_again(studio: &mut Studio, by_words: bool) {
        let layout = caption_layout(studio);
        let looks: Vec<(LaneId, CaptionLook)> = caption_lanes(studio)
            .0
            .into_iter()
            .filter_map(|lane| {
                let mut look = studio.doc().lanes.get(lane)?.captions.clone()?;
                if by_words {
                    look.title.max_width = 0.0;
                }
                Some((lane, look))
            })
            .collect();
        set_out(studio, looks, layout);
    }

    /// A style dropped on the timeline at `start`: its captions there take
    /// it, and where there is none, one is added to the caption track -
    /// made if there is none yet - with its words open to be typed.
    fn style_dropped(&mut self, studio: &mut Studio, id: &str, start: f64, seconds: f64) {
        self.pick(studio, id);
        let on = |row: &CaptionRow| row.start <= start + 0.01 && start + 0.01 < row.end;
        let rows = list_rows(studio);
        if let Some(row) = rows.iter().find(|row| on(row)) {
            let lane = row.lane;
            self.restyle_lanes(studio, id, vec![lane]);
            return;
        }
        let before: Vec<ItemId> = rows.iter().map(|row| row.id).collect();
        let words = t("captions.newCaption");
        let (base, scale) = caption_base(studio, meatika_text::is_khmer(&words));
        let look = (self.look().0, self.look().1 * scale);
        let cue = Cue {
            start: doc_view::tick(start),
            len: doc_view::len(seconds),
            words,
            times: Vec::new(),
            heard: None,
        };
        let motion = card_motion(studio);
        let Some(command) = place_captions(vec![cue], look, base.as_ref()) else {
            return;
        };
        studio.apply(meatika_host::captions::moving(command, &motion));
        let Some(made) = list_rows(studio)
            .into_iter()
            .find(|row| !before.contains(&row.id))
        else {
            return;
        };
        self.restyle_lanes(studio, id, vec![made.lane]);
        // Its words on the picture, open to be typed over.
        studio.seek((made.start + made.end) as f32 / 2.0);
        studio.open_words(&made.id.to_string(), 1);
    }

    /// The style `id` as the one captions are set in from now on, laid as
    /// it lays them.
    fn pick(&mut self, studio: &mut Studio, id: &str) {
        studio.prefs.caption_look = Some(id.to_owned());
        studio.prefs.caption_words_per_line = None;
        studio.prefs.caption_lines = None;
        studio.prefs.save(&studio.host.dirs);
    }

    /// Every caption lane cut again: each run of captions that reads as
    /// one sentence joined, then cut into captions of at most so many
    /// words, evenly - `mode` 0 a few (auto), 1 a phrase, 2 one word.
    /// One step, so one undo puts them back.
    fn segment(&mut self, studio: &mut Studio, mode: i32) {
        let most = match mode {
            2 => 1,
            1 => 8,
            _ => 4,
        };
        let rows = list_rows(studio);
        let mut edits: Vec<CaptionEdit> = Vec::new();
        for lane in caption_lanes(studio).0 {
            let lane_rows: Vec<&CaptionRow> = rows.iter().filter(|row| row.lane == lane).collect();
            let mut blocks: Vec<Vec<&CaptionRow>> = Vec::new();
            for row in lane_rows {
                let joins = blocks
                    .last()
                    .and_then(|block| block.last())
                    .is_some_and(|last| !ends_sentence(&last.text) && row.start - last.end < 0.6);
                if joins && let Some(block) = blocks.last_mut() {
                    block.push(row);
                } else {
                    blocks.push(vec![row]);
                }
            }
            for block in blocks {
                let first = block[0].id;
                for _ in 1..block.len() {
                    edits.push(CaptionEdit::Merge { item: first });
                }
                let words: usize = block
                    .iter()
                    .map(|row| row.text.split_whitespace().count())
                    .sum();
                if words <= most {
                    continue;
                }
                let pieces = words.div_ceil(most);
                let size = words.div_ceil(pieces);
                let mut cut = (size..words).step_by(size).collect::<Vec<_>>();
                cut.reverse();
                for at_word in cut {
                    edits.push(CaptionEdit::Split {
                        item: first,
                        at_word,
                    });
                }
            }
        }
        // Merges that change nothing are left out only when nothing
        // changes at all.
        if !edits.is_empty() {
            edit_captions(studio, edits);
        }
    }

    fn chosen(&self, studio: &Studio) -> Vec<ItemId> {
        list_rows(studio)
            .into_iter()
            .map(|row| row.id)
            .filter(|id| self.list_selected.contains(id))
            .collect()
    }

    /// A row clicked: the playhead to where the caption starts, and the
    /// selection as the keys held say.
    fn list_click(&mut self, studio: &mut Studio, index: usize, range: bool, toggle: bool) {
        let rows = list_rows(studio);
        let Some(row) = rows.get(index) else {
            return;
        };
        if range && let Some(anchor) = self.list_anchor.filter(|a| *a < rows.len()) {
            let (from, to) = (anchor.min(index), anchor.max(index));
            self.list_selected = rows[from..=to].iter().map(|row| row.id).collect();
        } else if toggle {
            if let Some(at) = self.list_selected.iter().position(|id| *id == row.id) {
                self.list_selected.remove(at);
            } else {
                self.list_selected.push(row.id);
            }
            self.list_anchor = Some(index);
        } else {
            self.list_selected = vec![row.id];
            self.list_anchor = Some(index);
        }
        studio.seek(row.start as f32);
    }

    /// The caption list's rows as the window draws them.
    pub fn list_data(&self, studio: &Studio) -> Vec<CaptionRowData> {
        let query = self.query.trim().to_lowercase();
        list_rows(studio)
            .into_iter()
            .enumerate()
            .filter(|(_, row)| query.is_empty() || row.text.to_lowercase().contains(&query))
            .map(|(index, row)| CaptionRowData {
                id: row.id.to_string().into(),
                index: index as i32,
                time: caption_time(row.start).into(),
                text: flat(&row.text).into(),
                selected: self.list_selected.contains(&row.id),
            })
            .collect()
    }

    /// A SubRip file's cues as captions where the file times them, with
    /// the sheet's look: one batch, one undo step. A file that is not
    /// UTF-8 is read as best it can be.
    fn import_srt(&mut self, studio: &mut Studio, path: &Path) {
        let cues = std::fs::read(path)
            .map_err(|error| error.to_string())
            .map(|bytes| {
                let extension = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("srt");
                meatika_host::srt::parse_as(extension, &String::from_utf8_lossy(&bytes))
            });
        let cues = match cues {
            Ok(cues) => cues,
            Err(error) => {
                log::warn!(
                    "captions: reading the subtitles in {} failed: {error}; no captions were placed",
                    crate::studio::file_name_of(&path.to_string_lossy())
                );
                studio.notify(&tf("captions.couldNotReadSubtitles", &[&error]), true);
                return;
            }
        };
        let khmer = cues.iter().any(|cue| meatika_text::is_khmer(&cue.text));
        let (base, scale) = caption_base(studio, khmer);
        let look = (self.look().0, self.look().1 * scale);
        let count = cues
            .iter()
            .filter(|cue| !cue.text.trim().is_empty())
            .count();
        let motion = card_motion(studio);
        let commands: Vec<Command> = srt_commands(cues, look, base.as_ref())
            .into_iter()
            .map(|command| meatika_host::captions::moving(command, &motion))
            .collect();
        if commands.is_empty() {
            studio.notify(&t("captions.noSubtitlesInFile"), true);
            return;
        }
        self.open = false;
        log::info!(
            "captions: placed {count} captions from the subtitles in {}",
            crate::studio::file_name_of(&path.to_string_lossy())
        );
        let _told = crate::studio::Asked::told();
        studio.apply(Command::Batch { commands });
        studio.notify(&tf("captions.addedCaptions", &[&count]), false);
    }

    /// Asks where to write the captions, offering the project's folder
    /// and its name. A phone has no such dialog: the file is written
    /// beside the project under a name nothing there has, and handed to
    /// the phone to put where its file manager shows it.
    fn ask_export_srt(&mut self, studio: &mut Studio) {
        if export_lane(studio).is_none() {
            studio.notify(&t("captions.noCaptionsToExport"), true);
            return;
        }
        let name = format!("{}.srt", file_stem(studio));
        // No project, no project folder: Documents, as anywhere else a
        // file is written with nothing better to offer.
        let folder = studio
            .session
            .as_ref()
            .map(|session| PathBuf::from(session.path()))
            .unwrap_or_else(|| PathBuf::from(crate::studio::home_folder("Documents")));
        let title = t("captions.exportSrt");
        let family = t("captions.subtitleFiles");
        crate::host::after_dialog(
            move || {
                let chosen = crate::platform::save_file(
                    &title,
                    &folder,
                    &name,
                    (family.as_str(), &["srt", "vtt", "txt"]),
                )?;
                Some(
                    if chosen.extension().is_some_and(|ext| {
                        ["srt", "vtt", "txt"]
                            .iter()
                            .any(|known| ext.eq_ignore_ascii_case(known))
                    }) {
                        chosen
                    } else {
                        chosen.with_extension("srt")
                    },
                )
            },
            |studio, _, _, path| studio.handle(Msg::Captions(CaptionsMsg::ExportSrtTo(path))),
        );
    }

    /// Writes the captions to `path` as SubRip, and says how many and
    /// where.
    fn export_srt(&mut self, studio: &mut Studio, path: &Path) {
        let Some(lane) = export_lane(studio) else {
            studio.notify(&t("captions.noCaptionsToExport"), true);
            return;
        };
        let cues = srt::title_cues(studio.doc(), Some(lane.lane));
        // A name ending in .vtt is WebVTT, for the web's players; any other
        // is SubRip.
        let vtt = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vtt"));
        // And .txt the words alone, a caption a line, as ChatCut writes it.
        let txt = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"));
        let text = if vtt {
            srt::write_vtt(&cues)
        } else if txt {
            cues.iter()
                .map(|cue| cue.text.replace('\n', " "))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n"
        } else {
            srt::write(&cues)
        };
        if let Err(error) = std::fs::write(path, text) {
            log::warn!(
                "captions: writing the subtitles to {} failed: {error}; nothing was exported",
                crate::studio::file_name_of(&path.to_string_lossy())
            );
            studio.notify(&tf("captions.couldNotWriteSubtitles", &[&error]), true);
            return;
        }
        log::info!(
            "captions: exported {} captions to {}",
            cues.len(),
            crate::studio::file_name_of(&path.to_string_lossy())
        );
        self.open = false;
        let count = cues.len();
        // Which lane was written goes without saying when it was the
        // selected title's, or the only lane with titles; otherwise the
        // notice says it was the busiest, and how to pick another.
        let busiest = lane.busiest && srt::title_lanes(studio.doc()) > 1;
        // Each key spelled out where it is used: scripts/locales.py finds
        // the strings the source asks for by reading it.
        let place = path.display().to_string();
        let said = if busiest {
            tf("captions.exportedBusiestLane", &[&count, &place])
        } else {
            tf("captions.exportedCaptions", &[&count, &place])
        };
        studio.notify(&said, false);
    }

    /// The sheet opened afresh. `clip` is the clip it was opened on, if
    /// any: the switch starts on when that clip has sound, or when a clip's
    /// menu asked for its voice (`voice`), in which case a clip without
    /// sound falls to the first clip that has some.
    /// On a desk the panel is the library's Captions page, not a sheet:
    /// the library is put in the dock if it was taken out, and turned to
    /// that page. A window too narrow for the library beside the work
    /// keeps the sheet.
    fn show_in_library(&mut self, studio: &mut Studio) {
        if studio.compact {
            return;
        }
        self.open = false;
        if !studio.dock.contains(crate::ui::PaneKind::Media) {
            crate::add_pane(studio, crate::ui::PaneKind::Media);
            studio.remember_layout_soon();
        }
        studio.captions_jump += 1;
    }

    fn open_on(&mut self, studio: &Studio, clip: Option<String>, voice: bool) {
        let installed = installed(&studio.settings.transcribers);
        let model = installed.iter().position(|model| model.active).unwrap_or(0);
        let sources = sources(studio);
        let sounding = clip.filter(|id| sources.iter().any(|source| &source.id == id));
        // A timeline with sound is captioned from its sound: the script is
        // for one that has none, or for whoever turns the switch off.
        let from_voice = voice || !sources.is_empty();
        // No one clip was meant, so all of them are.
        let every = sounding.is_none();
        let clip = sounding.or_else(|| {
            from_voice
                .then(|| sources.first().map(|source| source.id.clone()))
                .flatten()
        });
        *self = CaptionsPane {
            open: true,
            from_voice,
            clip,
            every,
            chosen_with: studio.sole_selection(),
            model,
            // A code the list no longer has is heard instead.
            language: studio
                .prefs
                .caption_language
                .clone()
                .filter(|code| language_row(Some(code)) > 0),
            timings: std::mem::take(&mut self.timings),
            shown: self.shown,
            spelling: std::mem::take(&mut self.spelling),
            ..CaptionsPane::default()
        };
    }

    /// The clip the panel transcribes, and the one its list shows - the
    /// same answer for both, so it never runs a clip it is not showing.
    /// The editor stays live under the panel: a clip with sound selected
    /// since the panel's clip was chosen is the one meant now, and is
    /// taken. Otherwise the chosen clip while it is still on the timeline
    /// with sound, and none - nothing to run - when it is not.
    fn subject_clip(&self, studio: &Studio, sources: &[Source]) -> Option<String> {
        follow_selection(
            studio.sole_selection(),
            self.chosen_with.as_deref(),
            self.clip.as_deref(),
            |id| sources.iter().any(|source| source.id == id),
        )
    }

    /// Whether the run is over every clip with sound: the first row is
    /// chosen, the timeline has more than one, and no clip with sound has
    /// been selected since - that one is the one meant, as it is for a
    /// chosen clip.
    fn every_now(&self, studio: &Studio, sources: &[Source]) -> bool {
        self.every
            && every_row(sources.len()) == 1
            && newly_selected(studio.sole_selection(), self.chosen_with.as_deref(), |id| {
                sources.iter().any(|source| source.id == id)
            })
            .is_none()
    }

    /// Where a caption sits and its size, before its style's own: low on
    /// the frame, at the middle size. Moved and sized after on the canvas.
    fn look(&self) -> (f64, f64) {
        (CAPTION_OFFSETS[0], CAPTION_SIZES[1])
    }

    /// The script as titles, one after another from the playhead.
    fn run_script(&mut self, studio: &mut Studio) {
        let lines = script_captions(&self.text);
        self.transcript.view.set(None);
        if lines.is_empty() {
            self.message = t("captions.nothingToCaptionYet");
            return;
        }
        let mut at = 0.0;
        let read: Vec<Heard> = lines
            .into_iter()
            .map(|(text, seconds)| {
                let start = at;
                at += seconds;
                read_line(text, start, at)
            })
            .collect();
        let cues = heard_cues(
            &set_lines(studio, read),
            None,
            f64::from(studio.playhead),
            1.0,
        );
        let (base, scale) = caption_base(studio, khmer_in(&cues));
        let look = (self.look().0, self.look().1 * scale);
        let count = cues.len();
        let motion = card_motion(studio);
        let commands: Vec<Command> = place_captions(cues, look, base.as_ref())
            .map(|command| meatika_host::captions::moving(command, &motion))
            .into_iter()
            .collect();
        self.open = false;
        log::info!(
            "captions: placed {count} captions from a script, from {:.2} s",
            studio.playhead
        );
        let _told = crate::studio::Asked::told();
        studio.apply(Command::Batch { commands });
        studio.notify(&tf("captions.addedCaptions", &[&count]), false);
    }

    /// The sheet's clip through the transcriber on a worker, reporting into
    /// the sheet as it goes.
    /// Begins a run over the timeline's sound: every clip with sound, or
    /// the one the panel shows.
    fn run_sound(&mut self, studio: &mut Studio) {
        let sources = sources(studio);
        let queue: VecDeque<String> = if self.every_now(studio, &sources) {
            sources.iter().map(|source| source.id.clone()).collect()
        } else {
            // The clip the panel shows, and no other: see `subject_clip`.
            self.subject_clip(studio, &sources).into_iter().collect()
        };
        self.run_queue(studio, queue);
    }

    /// Captions heard in these clips, one after another, from the
    /// captions' switch or menu rather than the Captions page: nothing is
    /// opened unless the run cannot start, when the page says why.
    fn hear(&mut self, studio: &mut Studio, clips: Vec<String>) {
        if self.running {
            self.show_in_library(studio);
            return;
        }
        let first = clips.first().cloned();
        self.open_on(studio, first, true);
        self.open = false;
        self.run_queue(studio, clips.into_iter().collect());
        if !self.running {
            self.show_in_library(studio);
        }
    }

    fn run_queue(&mut self, studio: &mut Studio, queue: VecDeque<String>) {
        if queue.is_empty() {
            self.message = t("captions.clipNoLongerTimeline");
            return;
        }
        if installed(&studio.settings.transcribers)
            .get(self.model)
            .is_none()
        {
            self.message = t("captions.downloadTranscriberModelFirst");
            return;
        }
        self.cues.clear();
        self.replacing = None;
        self.total = queue.len();
        self.done = 0;
        self.missed = 0;
        self.windows_done = 0.0;
        self.windows_all = queue
            .iter()
            .filter_map(|id| studio.clip(id))
            .map(|clip| windows_in(heard_seconds(clip)))
            .sum();
        self.queue = queue;
        self.message.clear();
        self.advance(studio);
    }

    /// Starts on the next clip of the run that can be started, and when
    /// there is none left lays down what the run heard.
    fn advance(&mut self, studio: &mut Studio) {
        while let Some(id) = self.queue.pop_front() {
            match self.run_clip(studio, &id) {
                Ok(()) => return,
                Err(why) => {
                    log::warn!("captions: a clip was not started on: {why}");
                    self.missed += 1;
                    self.done += 1;
                    self.message = why;
                }
            }
        }
        self.running = false;
        let cues = std::mem::take(&mut self.cues);
        let (base, scale) = caption_base(studio, khmer_in(&cues));
        let look = self.look();
        let look = (look.0, look.1 * scale);
        let count = cues
            .iter()
            .filter(|cue| !cue.words.trim().is_empty())
            .count();
        let motion = card_motion(studio);
        let Some(command) = place_captions(cues, look, base.as_ref())
            .map(|command| meatika_host::captions::moving(command, &motion))
        else {
            if self.missed > 0 {
                // Nothing to show for the run, and a reason: the panel
                // says it, and the notice when the panel is not there to.
                if !self.open {
                    studio.notify(&self.message, true);
                }
            } else {
                self.open = false;
                log::info!("captions: placed none · nothing was said");
                studio.notify(&t("captions.nothingSaidClip"), true);
            }
            return;
        };
        self.open = false;
        self.transcript.view.set(None);
        self.message.clear();
        log::info!(
            "captions: placed {count} captions from {} of {} clips",
            self.total - self.missed,
            self.total
        );
        let _told = crate::studio::Asked::told();
        // A clip heard again has new captions, not two sets of them.
        let items = replaced_by(studio, &command, self.replacing.take());
        let command = if items.is_empty() {
            command
        } else {
            Command::Batch {
                commands: vec![
                    Command::EditCaptions {
                        edits: vec![CaptionEdit::Delete { items }],
                    },
                    command,
                ],
            }
        };
        studio.apply(command);
        if self.missed > 0 {
            studio.notify(
                &tf("captions.addedCaptionsMissed", &[&count, &self.missed]),
                true,
            );
        } else {
            studio.notify(&tf("captions.addedCaptions", &[&count]), false);
        }
    }

    /// Starts the transcriber on one clip, or says why it cannot be.
    fn run_clip(&mut self, studio: &mut Studio, id: &str) -> Result<(), String> {
        let Some(clip) = studio.clip(id).cloned() else {
            return Err(t("captions.clipNoLongerTimeline"));
        };
        let Some(media) = doc_view::media_of(studio.committed(), &clip).cloned() else {
            return Err(t("captions.clipHasNoFile"));
        };
        let stream = match &clip.content {
            meatika_doc::model::Content::Media(cut) => cut.stream,
            _ => None,
        };
        let speed = doc_view::speed(&clip);
        let window = heard_seconds(&clip);
        let Some((model, megabytes)) = installed(&studio.settings.transcribers)
            .get(self.model)
            .map(|model| (model.id.clone(), model.megabytes))
        else {
            return Err(t("captions.downloadTranscriberModelFirst"));
        };
        let request = meatika_speech::transcribe::TranscribeRequest {
            prompt: Some(spelling_terms(&self.spelling).join(", ")),
            path: media.path.clone(),
            audio_stream: stream,
            source_start: doc_view::in_point_s(&clip),
            window,
            model_id: model.clone(),
            language: (!meatika_speech::transcribe::english_only(&model))
                .then(|| self.language.clone())
                .flatten(),
        };
        let dirs = studio.host.dirs.clone();
        let transcriber = Arc::clone(&studio.host.transcriber);
        // The run as the bar lays it out: the sound read in at a few
        // hundred times its length, the model loaded unless it still is,
        // and whisper a window at a time - at the pace the last run on
        // this model measured, or the estimate by its size.
        let windows = windows_in(request.window);
        let learned = self.timings.get(&model);
        let loaded = studio.host.transcriber.loaded_model().as_deref() == Some(model.as_str());
        let load = if loaded {
            0.0
        } else {
            learned.load.unwrap_or(0.5 + megabytes / 400.0)
        };
        // The fast model hears thirty seconds in under a second on a
        // laptop's CPU, whatever its size on disk.
        let per_window = learned
            .per_unit
            .unwrap_or(if model == meatika_speech::parakeet::ID {
                FAST_WINDOW_SECONDS
            } else if model == meatika_speech::khmer::ID {
                // Sent up and heard on Meatika's servers.
                KHMER_WINDOW_SECONDS
            } else {
                0.3 + megabytes * WINDOW_SECONDS_PER_MB
            });
        self.pace = Pace::new(vec![
            (Stage::Reading, 0.2 + request.window as f32 / 400.0),
            (Stage::Loading, load),
            (Stage::Working, windows * per_window),
        ]);
        self.subject = Some(Subject {
            clip: id.parse().ok(),
            start: doc_view::start_s(&clip),
            speed,
            model,
            windows,
        });
        self.running = true;
        self.message.clear();
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let report = move |stage: JobStage| {
                    on_ui_in_project(epoch, move |studio, _, _| {
                        studio.handle(Msg::Captions(CaptionsMsg::Progress(stage)));
                    });
                };
                // In a process of its own where the machine can start one:
                // whisper failing there costs the captions one run and never
                // the editor (#673, #736, #715). MEATIKA_TRANSCRIBE_IN_PROCESS
                // keeps it here.
                if std::env::var_os("MEATIKA_TRANSCRIBE_IN_PROCESS").is_none()
                    && let Ok(program) = std::env::current_exe()
                    && let Some(heard) =
                        meatika_speech::apart::transcribe(&program, &dirs, &request, report)
                {
                    return heard;
                }
                transcriber.transcribe(&dirs, &request, report)
            },
            |studio, _, _, result| studio.handle(Msg::Captions(CaptionsMsg::Finished(result))),
        );
        Ok(())
    }

    /// Whether the model the sheet has chosen hears only English.
    fn english_only(&self, studio: &Studio) -> bool {
        installed(&studio.settings.transcribers)
            .get(self.model)
            .is_some_and(|model| meatika_speech::transcribe::english_only(&model.id))
    }

    /// The sheet's language list: "Auto-detect", then every language
    /// whisper knows by its own name. An English-only model hears English
    /// and nothing else, so its list is English alone, and is not a choice.
    /// Empty while the sheet is closed, which is most of the time.
    pub fn language_rows(&self, studio: &Studio) -> Vec<slint::SharedString> {
        if !self.open && !self.shown {
            return Vec::new();
        }
        if self.english_only(studio) {
            return vec![ENGLISH.into()];
        }
        std::iter::once(t("captions.autoDetect").into())
            .chain(
                meatika_speech::transcribe::LANGUAGES
                    .iter()
                    .map(|(_, name)| (*name).into()),
            )
            .collect()
    }

    /// The sheet as Slint shows it.
    pub fn data(&self, studio: &Studio) -> CaptionsSheetData {
        let sources = if self.open || self.shown {
            sources(studio)
        } else {
            Vec::new()
        };
        let first = every_row(sources.len());
        let source = if self.every_now(studio, &sources) {
            0
        } else {
            self.subject_clip(studio, &sources)
                .and_then(|id| sources.iter().position(|source| source.id == id))
                .map_or(-1, |index| (index + first) as i32)
        };
        let labels: Vec<slint::SharedString> = (first == 1)
            .then(|| t("captions.everyClip").into())
            .into_iter()
            .chain(sources.into_iter().map(|source| source.label.into()))
            .collect();
        // One clip's bar, where it sits in the run's.
        let windows = self.subject.as_ref().map_or(0.0, |subject| subject.windows);
        let (before, share) = within(self.windows_done, windows, self.windows_all);
        let rest = (self.windows_all - self.windows_done - windows).max(0.0);
        let left = match self.subject.as_ref() {
            _ if self.pace.left < 0.0 => -1.0,
            _ if rest <= 0.0 => self.pace.left,
            Some(subject) => match self.timings.get(&subject.model).per_unit {
                Some(per) => self.pace.left + rest * per,
                None => -1.0,
            },
            None => -1.0,
        };
        let english_only = self.english_only(studio);
        CaptionsSheetData {
            open: self.open,
            from_voice: self.from_voice,
            sources: std::rc::Rc::new(slint::VecModel::from(labels)).into(),
            source,
            text: self.text.as_str().into(),
            model: self.model as i32,
            language: if english_only {
                0
            } else {
                language_row(self.language.as_deref()) as i32
            },
            language_fixed: english_only,
            running: self.running,
            progress: before + share * self.pace.floor,
            ceiling: before + share * self.pace.ceiling,
            step: self.pace.step,
            left,
            stage: match self.pace.stage() {
                Some(Stage::Loading) => t("captions.loadingTheModel"),
                Some(Stage::Working) if self.total > 1 => tf(
                    "captions.transcribingClipOf",
                    &[&(self.done + 1).min(self.total), &self.total],
                ),
                Some(Stage::Working) => t("captions.transcribing"),
                _ => t("captions.readingTheSound"),
            }
            .into(),
            ready: !installed(&studio.settings.transcribers).is_empty(),
            message: self.message.as_str().into(),
        }
    }
}

/// English, as the language list names it.
const ENGLISH: &str = "English";

/// The language list's row for `code`: 0, "Auto-detect", for none and
/// for a code the list does not have.
fn language_row(code: Option<&str>) -> usize {
    code.and_then(|code| {
        meatika_speech::transcribe::LANGUAGES
            .iter()
            .position(|(known, _)| *known == code)
    })
    .map_or(0, |index| index + 1)
}

/// The language at row `index` of the list; `None` for "Auto-detect" and
/// for a row past its end.
fn language_at(index: i32) -> Option<String> {
    usize::try_from(index)
        .ok()
        .and_then(|row| row.checked_sub(1))
        .and_then(|row| meatika_speech::transcribe::LANGUAGES.get(row))
        .map(|(code, _)| (*code).to_owned())
}

/// Imported cues keep the file's timing, including captions shorter than
/// generated speech segments. The title command applies the engine's minimum
/// clip duration where needed.
fn srt_commands(cues: Vec<srt::Cue>, look: (f64, f64), base: Option<&Title>) -> Vec<Command> {
    place_captions(meatika_host::srt::to_captions(cues), look, base)
        .into_iter()
        .collect()
}

/// The lane an SRT export writes out.
struct ExportLane {
    lane: LaneId,
    /// Chosen as the lane with the most titles, not by a selected title.
    busiest: bool,
}

/// The lane whose titles are written out as captions: the selected
/// title's; or with no title selected, the lane with the most titles -
/// captions come many to a lane, a title card one or two, and nothing
/// else in the document tells them apart (see `srt::busiest_title_lane`).
/// None when the timeline has no title.
fn export_lane(studio: &Studio) -> Option<ExportLane> {
    let selected = studio
        .sole_selection()
        .and_then(|id| studio.clip(&id))
        .filter(|clip| studio.kind(clip) == Kind::Text)
        .map(|clip| clip.lane);
    match selected {
        Some(lane) => Some(ExportLane {
            lane,
            busiest: false,
        }),
        None => srt::busiest_title_lane(studio.doc()).map(|lane| ExportLane {
            lane,
            busiest: true,
        }),
    }
}

/// The name an export is offered under: the project's, as one file name,
/// or "captions" with no project or no usable name.
fn file_stem(studio: &Studio) -> String {
    let name = studio
        .session
        .as_ref()
        .map(|session| session.name().to_owned())
        .unwrap_or_default();
    let stem: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if stem.is_empty() {
        "captions".to_owned()
    } else {
        stem.to_owned()
    }
}

/// [`CaptionsPane::subject_clip`] with the studio taken out: `selected`
/// the sole selection, `chosen_with` the selection when `clip` was chosen,
/// and `sounds` whether a clip is on the timeline with sound.
fn follow_selection(
    selected: Option<String>,
    chosen_with: Option<&str>,
    clip: Option<&str>,
    sounds: impl Fn(&str) -> bool,
) -> Option<String> {
    if let Some(selected) = newly_selected(selected, chosen_with, &sounds) {
        return Some(selected);
    }
    clip.filter(|id| sounds(id)).map(str::to_owned)
}

/// The clip with sound selected since the panel's choice was made, when
/// one has been: `selected` the sole selection now, `chosen_with` what it
/// was then.
fn newly_selected(
    selected: Option<String>,
    chosen_with: Option<&str>,
    sounds: impl Fn(&str) -> bool,
) -> Option<String> {
    selected
        .filter(|id| sounds(id))
        .filter(|id| Some(id.as_str()) != chosen_with)
}

/// How many rows the clip list has before its clips: one, "Every clip
/// with sound", when there is more than one clip to mean by it.
fn every_row(clips: usize) -> usize {
    usize::from(clips > 1)
}

/// The seconds of its file a clip plays, which is what is heard of it.
fn heard_seconds(clip: &meatika_doc::model::Item) -> f64 {
    doc_view::covered(clip).map_or_else(
        || doc_view::len_s(clip) * doc_view::speed(clip).abs(),
        |(_, span)| doc_view::dur_secs(span).abs(),
    )
}

/// The thirty-second windows the transcriber reads `seconds` of sound in.
fn windows_in(seconds: f64) -> f32 {
    (seconds / 30.0).ceil().max(1.0) as f32
}

/// Where one clip's bar sits in a run's: the part of the run before it,
/// and the part that is it, by their windows. The whole bar when the run
/// is the one clip.
fn within(done: f32, clip: f32, all: f32) -> (f32, f32) {
    if all <= 0.0 || clip >= all {
        return (0.0, 1.0);
    }
    ((done / all).clamp(0.0, 1.0), (clip / all).clamp(0.0, 1.0))
}

/// A clip on the timeline whose voice can be captioned, as the sheet's
/// list shows it.
struct Source {
    id: String,
    label: String,
}

/// The clips on the current timeline that have sound, in the order they
/// play: an audio clip, or a video whose file has an audio stream.
fn sources(studio: &Studio) -> Vec<Source> {
    let doc = studio.doc();
    let mut clips: Vec<_> = doc_view::items(doc)
        .into_iter()
        .filter(|(_, clip)| studio.clip_has_sound(clip))
        .map(|(id, clip)| {
            let name = doc_view::media_of(doc, clip)
                .map_or(clip.name.as_str(), |media| media.name.as_str());
            (clip.start, id, name.to_owned())
        })
        .collect();
    clips.sort_by_key(|(start, id, _)| (*start, *id));
    clips
        .into_iter()
        .map(|(start, id, name)| Source {
            id: id.to_string(),
            label: source_label(&name, doc_view::secs(start)),
        })
        .collect()
}

/// A clip as the list names it: its file and where it starts on the
/// timeline, so two clips of one file are told apart.
fn source_label(name: &str, start: f64) -> String {
    let seconds = start.max(0.0).floor() as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{name} · {hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{name} · {minutes}:{seconds:02}")
    }
}

/// `style` in the face its words need: its Khmer one where they are Khmer,
/// or where the styles are shown in Khmer.
fn in_script(studio: &Studio, style: CaptionPackage, khmer: bool) -> CaptionPackage {
    if khmer || !studio.prefs.caption_latin {
        style.in_khmer()
    } else {
        style
    }
}

/// The look captions are set in, before their own size and place: the
/// picked caption style's, with its words' looks, and the style's own
/// size as a multiple of the middle one. `khmer` for words that are.
fn caption_base(studio: &Studio, khmer: bool) -> (Option<Title>, f64) {
    match picked_style(studio) {
        Some(style) => {
            let style = in_script(studio, style, khmer);
            (Some(style.title(CAPTION_SIZES[1])), style.size)
        }
        None => (None, 1.0),
    }
}

/// Whether any of these cues is in Khmer.
fn khmer_in(cues: &[Cue]) -> bool {
    cues.iter().any(|cue| meatika_text::is_khmer(&cue.words))
}

/// What is said, set out as the picked style sets it.
fn set_lines(studio: &Studio, heard: Vec<Heard>) -> Vec<Heard> {
    let khmer = heard.iter().any(|line| meatika_text::is_khmer(&line.text));
    match caption_base(studio, khmer).0 {
        Some(title) => laid(studio, &title, caption_layout(studio), heard),
        None => heard,
    }
}

/// The captions that new ones, placed by `command`, take the place of:
/// all those on `lane` when it is being heard again, and those heard
/// before in the same clips, on the lowest caption lane that has any - a
/// lane over it is another set, as a translation is.
fn replaced_by(studio: &Studio, command: &Command, lane: Option<LaneId>) -> Vec<ItemId> {
    let doc = studio.doc();
    if let Some(lane) = lane {
        return doc_view::on_lane(doc, lane).map(|(id, _)| id).collect();
    }
    let Command::PlaceCaptions { cues, .. } = command else {
        return Vec::new();
    };
    let clips: Vec<ItemId> = cues.iter().filter_map(|cue| cue.heard).collect();
    let rows: Vec<CaptionRow> = list_rows(studio)
        .into_iter()
        .filter(|row| row.heard_in.is_some_and(|clip| clips.contains(&clip)))
        .collect();
    let lowest = doc_view::lanes(doc)
        .into_iter()
        .find(|lane| rows.iter().any(|row| row.lane == *lane));
    rows.into_iter()
        .filter(|row| Some(row.lane) == lowest)
        .map(|row| row.id)
        .collect()
}

/// The words of a speech clip `seconds` long that starts at `start`, as
/// captions heard in it: each line up for its share of the reading, its
/// words timed the same way. None for a script with no words.
pub fn speech_captions(
    studio: &Studio,
    text: &str,
    clip: ItemId,
    start: f64,
    seconds: f64,
) -> Option<Command> {
    let lines = set_lines(studio, spoken_lines(text, seconds));
    let cues = heard_cues(&lines, Some(clip), start, 1.0);
    let (base, scale) = caption_base(studio, khmer_in(&cues));
    let look = CaptionsPane::default().look();
    place_captions(cues, (look.0, look.1 * scale), base.as_ref())
        .map(|command| meatika_host::captions::moving(command, &card_motion(studio)))
}

/// A script's lines as they are said over `seconds`, by how long each is
/// written. What a voice is told to do, `[laugh]`, is not said.
fn spoken_lines(text: &str, seconds: f64) -> Vec<Heard> {
    let mut said = String::new();
    let mut inside = false;
    for c in text.chars() {
        match c {
            '[' => inside = true,
            ']' if inside => inside = false,
            _ if !inside => said.push(c),
            _ => {}
        }
    }
    let lines: Vec<String> = script_captions(&said)
        .into_iter()
        .map(|(line, _)| line)
        .collect();
    let weigh = |text: &str| text.chars().count() as f64;
    let whole: f64 = lines.iter().map(|line| weigh(line)).sum();
    if whole <= 0.0 || seconds <= 0.0 {
        return Vec::new();
    }
    let mut at = 0.0;
    lines
        .into_iter()
        .map(|line| {
            let start = at;
            let end = start + seconds * weigh(&line) / whole;
            at = end;
            read_line(line, start, end)
        })
        .collect()
}

/// A line read from `start` to `end`, each word its share of that by how
/// long it is written.
fn read_line(line: String, start: f64, end: f64) -> Heard {
    let weigh = |text: &str| text.chars().count() as f64;
    let letters: f64 = line.split_whitespace().map(weigh).sum();
    let mut at = start;
    let words = line
        .split_whitespace()
        .map(|word| {
            let from = at;
            at += (end - start) * weigh(word) / letters.max(1.0);
            HeardWord {
                start: from,
                end: at,
                text: word.to_owned(),
                keyword: false,
            }
        })
        .collect();
    Heard {
        start,
        end,
        text: line,
        words,
    }
}

/// How the picked caption style brings each caption on and takes it off.
fn card_motion(studio: &Studio) -> meatika_doc::model::Motion {
    picked_style(studio)
        .map(|style| style.motion)
        .unwrap_or_default()
}

/// How captions are laid on screen: the picked style's layout, with as many
/// words a line and lines at once as were asked for.
pub fn caption_layout(studio: &Studio) -> Layout {
    let base = picked_style(studio).map_or(Layout::SHORT, |style| style.layout);
    layout_asked(
        base,
        studio.prefs.caption_words_per_line,
        studio.prefs.caption_lines,
    )
}

/// `base` with so many words a line - none is the style's, zero as many as
/// fit - and so many lines.
fn layout_asked(base: Layout, words: Option<u32>, lines: Option<u32>) -> Layout {
    if words.is_none() && lines.is_none() {
        return base;
    }
    let words_per_line = match words {
        None => base.words_per_line,
        Some(0) => None,
        Some(most) => Some(most),
    };
    // A word a line is a word a screen, not a column of them.
    let usual = if words == Some(1) { 1 } else { base.lines };
    Layout {
        // As many words as were asked for: only the room they have says
        // otherwise.
        chars_per_line: if words.is_some() {
            200
        } else {
            base.chars_per_line
        },
        lines: lines.unwrap_or(usual).clamp(1, 3),
        words_per_line,
        max_seconds: 7.0,
    }
}

/// The captions of `lane` made `width` of the frame wide: as many words a
/// line as that holds, and as many lines at once as before.
pub fn set_width(studio: &mut Studio, lane: LaneId, width: f64) {
    let Some(mut look) = studio
        .doc()
        .lanes
        .get(lane)
        .and_then(|l| l.captions.clone())
    else {
        return;
    };
    let lines = caption_layout(studio).lines;
    studio.prefs.caption_words_per_line = Some(0);
    studio.prefs.caption_lines = Some(lines);
    studio.prefs.save(&studio.host.dirs);
    look.title.max_width = width;
    let layout = caption_layout(studio);
    set_out(studio, vec![(lane, look)], layout);
}

/// The lines heard laid out afresh: each run of lines that carry their
/// words cut again from the words, any line without kept as it is.
fn in_split(segments: Vec<Segment>, split: &Measured) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut words = Vec::new();
    for segment in segments {
        if segment.words.is_empty() {
            out.extend(split.cut(&std::mem::take(&mut words)));
            out.push(segment);
        } else {
            words.extend(segment.words);
        }
    }
    out.extend(split.cut(&words));
    out
}

/// The style captions are first set in, before one is picked.
const FIRST_STYLE: &str = "meatika.classic";

/// The caption style the sheet shows as picked and captions are set in:
/// the one remembered, while it is still installed, else Classic.
pub fn caption_style_id(studio: &Studio) -> &str {
    studio
        .prefs
        .caption_look
        .as_deref()
        .filter(|id| meatika_host::caption_styles::find(&studio.host.dirs, id).is_some())
        .unwrap_or(FIRST_STYLE)
}

/// The picked caption style itself.
fn picked_style(studio: &Studio) -> Option<CaptionPackage> {
    meatika_host::caption_styles::find(&studio.host.dirs, caption_style_id(studio))
}

/// Longest a caption line gets before it is wrapped: about what two lines
/// of broadcast subtitle hold, and what a reader takes in at a glance.
const CAPTION_CHARS: usize = 42;

/// A script as caption lines, each with how long it stays up: a line's
/// reading time at [`CHARS_PER_SECOND`], held to one second at least so
/// a short word is not a flicker, and seven at most so a long line does
/// not hang. A line break in the script is a break the author asked for;
/// within a paragraph a sentence is a caption, and a long sentence wraps
/// at its words.
fn script_captions(text: &str) -> Vec<(String, f64)> {
    spaced(text)
        .lines()
        .flat_map(sentences)
        .flat_map(|sentence| wrap_caption(&sentence))
        .map(|line| {
            let seconds =
                (line.chars().count() as f64 / f64::from(CHARS_PER_SECOND)).clamp(1.0, 7.0);
            (line, seconds)
        })
        .collect()
}

/// A paragraph's sentences. A full stop, question or exclamation mark ends
/// one when it is followed by space or by the end - so "3.5" and "e.g." hold
/// together - and the CJK marks end one on their own.
fn sentences(paragraph: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = paragraph.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        let ends = match ch {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|next| next.is_whitespace()),
            _ => false,
        };
        if ends {
            let sentence = current.trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
            current.clear();
        }
    }
    let rest = current.trim();
    if !rest.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

/// A sentence in lines of at most [`CAPTION_CHARS`], broken between words;
/// a word longer than a line, or a run of CJK with no spaces, is broken
/// where it must be.
fn wrap_caption(sentence: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_chars = 0;
    for word in sentence.split_whitespace() {
        let word_chars = word.chars().count();
        if line_chars > 0 && line_chars + 1 + word_chars > CAPTION_CHARS {
            lines.push(std::mem::take(&mut line));
            line_chars = 0;
        }
        if word_chars > CAPTION_CHARS {
            let mut piece = String::new();
            for ch in word.chars() {
                piece.push(ch);
                if piece.chars().count() == CAPTION_CHARS {
                    lines.push(std::mem::take(&mut piece));
                }
            }
            line = piece;
            line_chars = line.chars().count();
            continue;
        }
        if line_chars > 0 {
            line.push(' ');
            line_chars += 1;
        }
        line.push_str(word);
        line_chars += word_chars;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    even_out(&mut lines);
    lines
}

/// A last line of a word or two shares the line before it: on its own it
/// would be up for a blink.
fn even_out(lines: &mut Vec<String>) {
    let count = |text: &str| text.chars().count();
    let [.., before, last] = lines.as_slice() else {
        return;
    };
    if count(last) * 3 >= CAPTION_CHARS || !before.contains(' ') {
        return;
    }
    let both = format!("{before} {last}");
    let half = count(&both) / 2;
    let Some(at) = both
        .match_indices(' ')
        .map(|(at, _)| at)
        .min_by_key(|at| count(&both[..*at]).abs_diff(half))
    else {
        return;
    };
    let (first, second) = (both[..at].to_owned(), both[at + 1..].to_owned());
    lines.truncate(lines.len() - 2);
    lines.extend([first, second]);
}

/// Every caption of the timeline showing, in time order.
pub fn list_rows(studio: &Studio) -> Vec<CaptionRow> {
    let doc = studio.doc();
    doc.view
        .showing
        .map(|sequence| caption_rows(doc, sequence, None))
        .unwrap_or_default()
}

/// The caption list's edits as one step.
/// Whether the captions are shown in upper case: the first caption
/// lane's look says.
pub fn captions_upper(studio: &Studio) -> bool {
    let doc = studio.doc();
    caption_lanes(studio)
        .0
        .first()
        .and_then(|lane| doc.lanes.get(*lane)?.captions.as_ref())
        .is_some_and(|look| look.title.case == meatika_doc::model::TextCase::Upper)
}

/// The caption lane at a header's row; none for -1, the bar's menu, or a
/// row that is not a caption lane.
fn menu_lane(studio: &Studio, row: i32) -> Option<LaneId> {
    let lane = studio.row_track(row)?;
    studio.doc().lanes.get(lane)?.captions.as_ref()?;
    Some(lane)
}

/// Whether a caption's words end a sentence.
fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .ends_with(['.', '!', '?', '…', '。', '！', '？', '។', '៕'])
}

/// Words a caption is not carried by, in the languages captions are most
/// often heard in: the keyword is never one of them.
const SMALL_WORDS: &[&str] = &[
    "the", "and", "that", "this", "with", "from", "have", "will", "your", "about", "what", "when",
    "they", "them", "then", "there", "their", "were", "been", "just", "into", "than", "also",
    "very", "some", "here", "would", "could", "should", "which", "where", "while", "because",
    "these", "those", "other", "only", "really", "being", "does", "doing",
];

/// The word that carries a caption, by its place among the caption's
/// words: the longest that is not a small word, of four letters or more;
/// none for a caption with no such word.
fn keyword_of(text: &str) -> Option<usize> {
    text.split_whitespace()
        .enumerate()
        .map(|(index, word)| {
            let bare: String = word.chars().filter(|c| c.is_alphanumeric()).collect();
            (index, bare)
        })
        .filter(|(_, bare)| {
            bare.chars().count() >= 4 && !SMALL_WORDS.contains(&bare.to_lowercase().as_str())
        })
        .max_by_key(|(index, bare)| (bare.chars().count(), std::cmp::Reverse(*index)))
        .map(|(index, _)| index)
}

/// A caption's words with their punctuation taken out: what sits at a
/// word's ends, and a word that is nothing else. An apostrophe or hyphen
/// inside a word stays.
fn unpunctuated(text: &str) -> String {
    text.split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A caption's words on one line, as its clip and the caption list show them: where
/// its lines break is how it is laid on screen, and not part of its words.
pub fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `new` words broken into lines where `old` was: after as many words.
fn with_breaks(old: &str, new: &str) -> String {
    let mut breaks = Vec::new();
    let mut count = 0;
    for line in old.lines() {
        count += line.split_whitespace().count();
        breaks.push(count);
    }
    breaks.pop();
    broken(new, |index| breaks.contains(&index))
}

/// The words of `text`, a line break before each word `starts` names and a
/// space before every other.
fn broken(text: &str, starts: impl Fn(usize) -> bool) -> String {
    let mut out = String::new();
    for (index, word) in text.split_whitespace().enumerate() {
        if index > 0 {
            out.push(if starts(index) { '\n' } else { ' ' });
        }
        out.push_str(word);
    }
    out
}

/// The words heard set apart where their language runs them together: each
/// a word of its own, with its share of the time by how long it is written.
fn space_segments(segments: &mut [Segment]) {
    for segment in segments {
        if !meatika_host::spacing::has_khmer(&segment.text) {
            continue;
        }
        segment.text = spaced(&segment.text);
        segment.words = std::mem::take(&mut segment.words)
            .into_iter()
            .flat_map(|word| {
                let apart = spaced(&word.text);
                let pieces: Vec<&str> = apart.split_whitespace().collect();
                let letters: usize = pieces.iter().map(|piece| piece.chars().count()).sum();
                let long = (word.end - word.start) / letters.max(1) as f64;
                let mut at = word.start;
                pieces
                    .into_iter()
                    .map(|piece| {
                        let start = at;
                        at += long * piece.chars().count() as f64;
                        meatika_speech::words::Word {
                            start,
                            end: at,
                            text: piece.to_owned(),
                            confidence: word.confidence,
                            keyword: word.keyword,
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
    }
}

fn edit_captions(studio: &mut Studio, edits: Vec<CaptionEdit>) {
    studio.apply(Command::EditCaptions { edits });
}

/// The word of `text` a caret at byte `caret` is in, or the next one
/// when it is between words, counted as whitespace parts them.
fn word_at(text: &str, caret: usize) -> Option<usize> {
    let at = text
        .char_indices()
        .take_while(|(byte, _)| *byte < caret)
        .count() as u32;
    let spans = meatika_doc::model::word_spans(text);
    spans
        .iter()
        .position(|(_, from, to)| at >= *from && at <= *to)
        .or_else(|| spans.iter().position(|(_, from, _)| *from >= at))
}

/// Where a caption starts, as the list shows it: minutes, seconds and
/// hundredths.
fn caption_time(seconds: f64) -> String {
    let hundredths = (seconds.max(0.0) * 100.0).round() as u64;
    format!(
        "{}:{:02}.{:02}",
        hundredths / 6000,
        hundredths / 100 % 60,
        hundredths % 100
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_track_has_a_tag_an_empty_one_by_where_it_is() {
        use super::LaneKind::{Captions, Empty, Picture, Sound, WasPicture};
        use super::tags_of;
        assert_eq!(
            tags_of(&[Captions, Empty, Picture, Sound, Empty]),
            ["C1", "V2", "V1", "A1", "A2"]
        );
        assert_eq!(tags_of(&[Empty]), ["V1"]);
        // A picture moved to a lane over its own leaves one for pictures.
        assert_eq!(tags_of(&[Picture, WasPicture, Sound]), ["V2", "V1", "A1"]);
        assert_eq!(tags_of(&[Picture, Sound, WasPicture]), ["V1", "A1", "A2"]);
        assert_eq!(tags_of(&[Picture, WasPicture, Empty]), ["V2", "V1", "A1"]);
        assert_eq!(tags_of(&[Empty, Empty, Empty]), ["V2", "V1", "A1"]);
        assert_eq!(tags_of(&[Empty, Sound, Empty]), ["V1", "A1", "A2"]);
    }

    #[test]
    fn the_keyword_is_the_longest_word_that_is_not_a_small_one() {
        assert_eq!(
            super::keyword_of("then add captions with one click"),
            Some(2)
        );
        assert_eq!(super::keyword_of("and the of it"), None);
        // A tie goes to the earlier word.
        assert_eq!(super::keyword_of("pick color, shape"), Some(1));
        assert_eq!(super::keyword_of("Hello, everyone."), Some(1));
    }

    #[test]
    fn a_caption_edited_as_one_line_keeps_where_its_lines_break() {
        assert_eq!(flat("one two\nthree"), "one two three");
        assert_eq!(
            with_breaks("one two\nthree", "one 2 three four"),
            "one 2\nthree four"
        );
        assert_eq!(with_breaks("one two\nthree", "one"), "one");
        assert_eq!(with_breaks("one two", "one two three"), "one two three");
    }

    #[test]
    fn a_layout_is_the_styles_until_another_is_asked_for() {
        use super::{Layout, layout_asked};
        let style = Layout {
            lines: 2,
            words_per_line: Some(4),
            ..Layout::SHORT
        };
        assert_eq!(layout_asked(style, None, None), style);
        // Two words a line stay at the style's two lines, and no more.
        let two = layout_asked(style, Some(2), None);
        assert_eq!((two.words_per_line, two.lines), (Some(2), 2));
        let one = layout_asked(style, Some(1), None);
        assert_eq!((one.words_per_line, one.lines), (Some(1), 1));
        let fit = layout_asked(style, Some(0), Some(1));
        assert_eq!((fit.words_per_line, fit.lines), (None, 1));
        assert_eq!(layout_asked(style, None, Some(1)).words_per_line, Some(4));
    }

    #[test]
    fn khmer_heard_or_written_has_its_words_set_apart() {
        let mut heard = vec![Segment {
            start: 0.0,
            end: 2.0,
            text: "ខ្ញុំទៅសាលារៀន".to_owned(),
            words: vec![meatika_speech::words::Word {
                start: 0.0,
                end: 2.0,
                text: "ខ្ញុំទៅសាលារៀន".to_owned(),
                confidence: 1.0,
                keyword: false,
            }],
        }];
        space_segments(&mut heard);
        assert_eq!(heard[0].text, "ខ្ញុំ ទៅ សាលារៀន");
        let words: Vec<&str> = heard[0]
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect();
        assert_eq!(words, ["ខ្ញុំ", "ទៅ", "សាលារៀន"]);
        assert!((heard[0].words[2].end - 2.0).abs() < 1e-9);
        assert_eq!(spoken_lines("ខ្ញុំទៅសាលារៀន", 3.0)[0].words.len(), 3);
    }

    #[test]
    fn punctuation_comes_off_the_ends_of_words_only() {
        assert_eq!(
            super::unpunctuated("Hello, everyone — don't stop!"),
            "Hello everyone don't stop"
        );
        assert_eq!(
            super::unpunctuated("well-known, right?"),
            "well-known right"
        );
    }

    #[test]
    fn speech_is_captioned_over_its_whole_length() {
        let lines = super::spoken_lines("Hello [laugh] there. This one is longer.", 8.0);
        assert_eq!(lines.len(), 2);
        assert!(!lines[0].text.contains("laugh"));
        assert_eq!(lines[0].start, 0.0);
        assert_eq!(lines[0].end, lines[1].start);
        assert!((lines[1].end - 8.0).abs() < 1e-9);
        assert!((lines[1].words.last().unwrap().end - 8.0).abs() < 1e-9);
        assert!(super::spoken_lines("[sigh]", 3.0).is_empty());
    }

    #[test]
    fn a_sentence_ends_at_its_mark_in_any_script() {
        assert!(super::ends_sentence("Welcome to the new video. "));
        assert!(super::ends_sentence("សួស្តី។"));
        assert!(!super::ends_sentence("Today, we will talk"));
    }

    use super::*;

    /// A file's cues land as one edit, a short one and a two-line one
    /// kept as they were, and the captions written out read back as the
    /// file's own cues.
    #[test]
    fn imported_srt_preserves_short_cues_and_multiline_text() {
        let cues = meatika_host::srt::parse(
            "1\n00:00:01,000 --> 00:00:01,100\nOlá\nAção\n\n2\n00:00:02,000 --> 00:00:03,000\nFim\n",
        );
        let commands = super::srt_commands(cues.clone(), (0.35, 0.04), None);
        assert_eq!(commands.len(), 1, "one edit, so one undo takes them all");
        let mut bench = crate::doc_view::bench::Bench::new();
        bench.apply(&meatika_doc::commands::Command::Batch { commands });
        let exported = crate::srt::write(&crate::srt::title_cues(bench.doc(), None));
        assert_eq!(meatika_host::srt::parse(&exported), cues);
        assert_eq!(crate::srt::title_cues(bench.doc(), None).len(), 2);
    }

    /// The panel floats over a live editor: a clip with sound selected
    /// since the panel's clip was chosen is the one it shows and runs; a
    /// pick from its list holds until the selection moves again; and a
    /// chosen clip gone from the timeline is not run unseen.
    #[test]
    fn the_captioned_clip_follows_a_new_selection_of_a_clip_with_sound() {
        let sounds = |id: &str| ["a", "b", "c"].contains(&id);
        let follow = |selected: Option<&str>, chosen_with: Option<&str>, clip: Option<&str>| {
            super::follow_selection(selected.map(str::to_owned), chosen_with, clip, sounds)
        };
        // Opened on A, A still selected: A.
        assert_eq!(
            follow(Some("a"), Some("a"), Some("a")).as_deref(),
            Some("a")
        );
        // B selected on the timeline since: B.
        assert_eq!(
            follow(Some("b"), Some("a"), Some("a")).as_deref(),
            Some("b")
        );
        // C picked from the list with B selected: C, until the selection moves.
        assert_eq!(
            follow(Some("b"), Some("b"), Some("c")).as_deref(),
            Some("c")
        );
        // A title selected - no sound - leaves the choice alone.
        assert_eq!(
            follow(Some("t"), Some("b"), Some("c")).as_deref(),
            Some("c")
        );
        // The chosen clip deleted: nothing to run, rather than a clip unseen.
        assert_eq!(follow(None, None, Some("gone")), None);
    }

    /// Row 0 is "Auto-detect", and a language's row reads back as the
    /// same language; a code the list lacks, or a row past it, is heard.
    #[test]
    fn every_clip_is_offered_only_when_there_is_more_than_one() {
        assert_eq!(every_row(0), 0);
        assert_eq!(every_row(1), 0);
        assert_eq!(every_row(12), 1);
    }

    #[test]
    fn a_clip_selected_since_the_choice_is_the_one_meant_over_every_clip() {
        let sounds = |id: &str| id != "title";
        // Nothing selected since: the choice stands.
        assert_eq!(newly_selected(None, None, sounds), None);
        assert_eq!(newly_selected(Some("a".into()), Some("a"), sounds), None);
        // A clip with sound picked on the timeline since is meant instead.
        assert_eq!(
            newly_selected(Some("b".into()), Some("a"), sounds).as_deref(),
            Some("b")
        );
        // One without sound is not.
        assert_eq!(
            newly_selected(Some("title".into()), Some("a"), sounds),
            None
        );
    }

    #[test]
    fn a_clips_bar_sits_in_its_runs_by_the_sound_in_each() {
        // One clip is the whole bar.
        assert_eq!(within(0.0, 4.0, 4.0), (0.0, 1.0));
        assert_eq!(within(0.0, 0.0, 0.0), (0.0, 1.0));
        // The third of three, a long one after two short: the last half.
        assert_eq!(within(4.0, 4.0, 8.0), (0.5, 0.5));
        // A run's bar only goes forward from clip to clip.
        let (first, share) = within(0.0, 2.0, 8.0);
        let (second, _) = within(2.0, 2.0, 8.0);
        assert!((first + share - second).abs() < 1e-6);
    }

    #[test]
    fn a_language_row_reads_back_as_its_code() {
        assert_eq!(super::language_row(None), 0);
        assert_eq!(super::language_row(Some("klingon")), 0);
        assert_eq!(super::language_at(0), None);
        assert_eq!(super::language_at(-1), None);
        assert_eq!(super::language_at(100_000), None);
        let row = super::language_row(Some("id"));
        assert!(row > 0);
        assert_eq!(super::language_at(row as i32).as_deref(), Some("id"));
        assert_eq!(
            meatika_speech::transcribe::LANGUAGES[row - 1].1,
            "Bahasa Indonesia"
        );
    }

    #[test]
    fn imported_srt_ignores_empty_captions() {
        let cues = vec![crate::srt::Cue {
            start: meatika_doc::Tick::ZERO,
            end: crate::doc_view::tick(1.0),
            text: "  ".into(),
        }];
        assert!(super::srt_commands(cues, (0.35, 0.04), None).is_empty());
    }

    /// A clip in the voice list is its file and where it starts, in
    /// minutes and seconds, with hours once there are any.
    #[test]
    fn a_voice_is_named_by_its_file_and_where_it_starts() {
        assert_eq!(source_label("Interview.mp4", 0.0), "Interview.mp4 · 0:00");
        assert_eq!(source_label("Interview.mp4", 72.9), "Interview.mp4 · 1:12");
        assert_eq!(source_label("Talk.wav", 3_725.0), "Talk.wav · 1:02:05");
        assert_eq!(source_label("Talk.wav", -1.0), "Talk.wav · 0:00");
    }

    /// A script becomes one caption per sentence, a hand line break is
    /// kept, a long sentence wraps at its words, and each line is held for
    /// its reading time within one to seven seconds.
    #[test]
    fn a_script_is_cut_into_readable_lines() {
        let lines = script_captions(
            "Hello there. This is version 3.5, mind!\n\nA sentence that runs on for far \
             longer than a caption line has any business running on for. Ok?",
        );
        let text: Vec<&str> = lines.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(
            text,
            [
                "Hello there.",
                "This is version 3.5, mind!",
                "A sentence that runs on for far longer",
                "than a caption line has any business",
                "running on for.",
                "Ok?",
            ]
        );
        assert!(
            lines
                .iter()
                .all(|(_, seconds)| (1.0..=7.0).contains(seconds))
        );
        assert_eq!(lines[0].1, 1.0);
        assert!(lines[2].1 > lines[0].1);
        assert!(script_captions("  \n ").is_empty());
        assert_eq!(script_captions("你好。再见！").len(), 2);
    }
}
