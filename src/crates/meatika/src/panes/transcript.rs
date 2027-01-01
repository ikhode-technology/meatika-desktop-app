// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The Captions page's transcript: the words heard on one track of sound,
//! or in the one recording of it that was clicked, read as text and edited as text. Taking words out of it takes them out
//! of the video, on every track at once, and closes the gap they leave;
//! a silence between words is cut the same way.
//!
//! The words are the captions' own, each where its caption says it is
//! said, so nothing here is kept twice: an edit is made to the timeline
//! and the transcript is read off it again.

use meatika_doc::commands::{CaptionEdit, Command};
use meatika_doc::model::{Item, ItemId, LaneId, MediaId, word_spans};
use meatika_doc::Tick;
use meatika_host::captions::CaptionRow;

use crate::doc_view;
use crate::i18n::{t, tf};
use crate::panes::captions::{list_rows, sound_lanes};
use crate::studio::Studio;
use crate::ui::{TranscriptBlock, TranscriptWord};

/// The shortest silence the transcript shows as a gap, in seconds.
const GAP: f64 = 0.4;

/// What can be done to the transcript.
#[derive(Clone, Debug)]
pub enum TranscriptMsg {
    /// The voice at this row of the page's list.
    Voice(i32),
    /// The words a caption at a time, or as running text.
    ByCaption(bool),
    /// The words from one to another chosen; -1 for none.
    Select(i32, i32),
    /// Every word chosen.
    SelectAll,
    /// A drag over the words ended; a click on one, when nothing was
    /// dragged, takes the playhead to it.
    Brushed {
        /// Pressed and let go in one place.
        clicked: bool,
    },
    /// The playhead to this word.
    Seek(i32),
    /// The words chosen taken out of the video.
    Cut,
    /// The silence of the gap at this block taken out.
    CutGap(i32),
    /// The words chosen written another way.
    Correct(String),
    /// What the Captions page shows.
    View(View),
}

/// What the Captions page shows, in the order the window counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// The words heard, as text.
    Words,
    /// The caption styles.
    Styles,
    /// How captions are made: which sound, how it is heard and laid.
    Options,
    /// A script typed instead of a voice heard.
    Script,
}

impl View {
    /// The view the window counts as `index`.
    pub fn at(index: i32) -> View {
        match index {
            1 => View::Styles,
            2 => View::Options,
            3 => View::Script,
            _ => View::Words,
        }
    }
}

/// One word, where it is said on the timeline.
#[derive(Clone, Debug, PartialEq)]
struct Word {
    text: String,
    start: f64,
    end: f64,
    caption: ItemId,
    /// Which of its caption's words it is.
    nth: usize,
}

/// A run of words, or a silence.
#[derive(Clone, Debug, PartialEq)]
enum Block {
    Words(std::ops::Range<usize>),
    Gap(f64, f64),
}

/// The transcript as last read off the timeline.
#[derive(Clone, Debug, Default, PartialEq)]
struct Read {
    words: Vec<Word>,
    blocks: Vec<Block>,
}

/// What a clip's sound is of. The pieces a clip is cut into are one
/// recording still, so cutting words out of it leaves its transcript whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recording {
    /// A file.
    File(MediaId),
    /// A nested timeline, on its own.
    Clip(ItemId),
}

impl Recording {
    fn of(id: ItemId, clip: &Item) -> Recording {
        doc_view::media_id(clip).map_or(Recording::Clip(id), Recording::File)
    }
}

/// A voice the page can read, as its list names it.
struct Voice {
    /// None for the whole timeline.
    lane: Option<LaneId>,
    /// None for everything on the track.
    recording: Option<Recording>,
    name: String,
}

/// `spans` with every stretch of `others` taken out of them.
fn without(spans: Vec<(f64, f64)>, others: &[(f64, f64)]) -> Vec<(f64, f64)> {
    others.iter().fold(spans, |spans, (from, to)| {
        spans
            .into_iter()
            .flat_map(|(a, b)| {
                if *to <= a || *from >= b {
                    [(a, b), (b, b)]
                } else {
                    [(a, from.max(a)), (to.min(b), b)]
                }
            })
            .filter(|(a, b)| b - a > 1e-6)
            .collect()
    })
}

/// The transcript page's state.
#[derive(Default)]
pub struct Transcript {
    /// The track asked for; none is the whole timeline.
    lane: std::cell::Cell<Option<LaneId>>,
    by_caption: bool,
    chosen: std::cell::Cell<Option<(usize, usize)>>,
    /// The view asked for; none is the words.
    pub view: std::cell::Cell<Option<View>>,
    /// The captions selected on the timeline when the page was last drawn:
    /// one selected since brings the words back, whatever the page showed.
    picked: std::cell::RefCell<Vec<String>>,
    /// The recording the words are of, on a track with several; none is
    /// everything on the track.
    recording: std::cell::Cell<Option<Recording>>,
    /// What was selected then: a clip with sound selected since is the one
    /// wanted, unless its press said so already.
    selected: std::cell::RefCell<Vec<String>>,
    pressed: std::cell::Cell<bool>,
    /// The words the drag under way is over.
    over: std::collections::BTreeSet<usize>,
    read: std::cell::RefCell<Read>,
}

/// The words of `rows` in the order they are said, a word with no time of
/// its own given an even share of its caption.
fn words_of(rows: &[CaptionRow]) -> Vec<Word> {
    let mut words = Vec::new();
    for row in rows {
        let count = row.words.len().max(1) as f64;
        let share = (row.end - row.start) / count;
        let starts: Vec<f64> = row
            .words
            .iter()
            .enumerate()
            .map(|(nth, word)| {
                word.start
                    .unwrap_or(row.start + share * nth as f64)
                    .clamp(row.start, row.end)
            })
            .collect();
        for (nth, word) in row.words.iter().enumerate() {
            let start = starts[nth];
            let next = starts.get(nth + 1).copied().unwrap_or(row.end);
            let end = word.end.unwrap_or(next).clamp(start, next.max(start));
            words.push(Word {
                text: word.text.clone(),
                start,
                end,
                caption: row.id,
                nth,
            });
        }
    }
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    words
}

/// The silences of at least `least` seconds between the words, and before
/// the first and after the last while the sound (`from` to `to`) runs.
/// Where `others` play is no silence.
fn silences(words: &[Word], from: f64, to: f64, least: f64, others: &[(f64, f64)]) -> Vec<(usize, f64, f64)> {
    let mut out: Vec<(usize, f64, f64)> = Vec::new();
    let mut last = from;
    for (index, word) in words.iter().enumerate() {
        if word.start - last >= least {
            out.push((index, last, word.start));
        }
        last = last.max(word.end);
    }
    if to - last >= least && !words.is_empty() {
        out.push((words.len(), last, to));
    }
    out.into_iter()
        .flat_map(|(index, a, b)| {
            without(vec![(a, b)], others).into_iter().map(move |(a, b)| (index, a, b))
        })
        .filter(|(_, a, b)| b - a >= least)
        .collect()
}

/// The page's blocks: running text broken at each silence, and at each
/// caption too when read a caption at a time.
fn blocks_of(words: &[Word], from: f64, to: f64, by_caption: bool, others: &[(f64, f64)]) -> Vec<Block> {
    let gaps = silences(words, from, to, GAP, others);
    let mut out = Vec::new();
    let mut begun = 0;
    let mut gap = gaps.iter().peekable();
    for index in 0..=words.len() {
        let mut silence = gap.next_if(|(at, _, _)| *at == index);
        let turns = by_caption
            && index > begun
            && words.get(index).is_some_and(|word| word.caption != words[index - 1].caption);
        if (silence.is_some() || turns || index == words.len()) && index > begun {
            out.push(Block::Words(begun..index));
            begun = index;
        }
        while let Some((_, a, b)) = silence {
            out.push(Block::Gap(*a, *b));
            silence = gap.next_if(|(at, _, _)| *at == index);
        }
    }
    out
}

/// What cutting the words `a..=b` takes out: from the first to where the
/// next one starts when it follows at once, so no scrap of quiet is left.
fn span_of(words: &[Word], a: usize, b: usize) -> Option<(f64, f64)> {
    let first = words.get(a)?;
    let last = words.get(b)?;
    let end = match words.get(b + 1) {
        Some(next) if next.start - last.end < GAP => next.start,
        _ => last.end,
    };
    (end > first.start).then_some((first.start, end))
}

/// The words of the captions `picked`, first and last.
fn words_of_captions(words: &[Word], picked: &[String]) -> Option<(usize, usize)> {
    let of = |word: &Word| picked.iter().any(|id| *id == word.caption.to_string());
    words.iter().position(of).zip(words.iter().rposition(of))
}

impl Transcript {
    /// The rows with sound, and the one the transcript is of: the one
    /// asked for, or none for every one of them.
    fn sounding(&self, studio: &Studio) -> (Vec<(LaneId, String)>, Option<LaneId>) {
        let lanes: Vec<(LaneId, String)> =
            sound_lanes(studio).into_iter().map(|lane| (lane.id, lane.tag)).collect();
        let lane = self
            .lane
            .get()
            .filter(|lane| lanes.iter().any(|(id, _)| id == lane));
        (lanes, lane)
    }

    /// The page turned to the whole timeline, as it is with nothing chosen.
    fn show_all(&self) {
        if self.lane.take().is_some() | self.recording.take().is_some() {
            // The words chosen were counted among another's.
            self.chosen.set(None);
        }
    }

    /// The recording read on `lane`: the one clicked, while it is there.
    fn recording(&self, studio: &Studio, lane: Option<LaneId>) -> Option<Recording> {
        let lane = lane?;
        self.recording.get().filter(|wanted| {
            doc_view::on_lane(studio.doc(), lane)
                .any(|(id, clip)| studio.clip_has_sound(clip) && Recording::of(id, clip) == *wanted)
        })
    }

    /// Everything on the timeline there can be words of: where there are
    /// several, all of it first; then each recording by its file's name,
    /// and before those of a track with several, all of the track at once. A name met twice says which track it is on.
    fn voices(&self, studio: &Studio) -> Vec<Voice> {
        let doc = studio.doc();
        let mut voices: Vec<(Voice, String)> = Vec::new();
        let lanes = self.sounding(studio).0;
        let several = lanes.len() > 1;
        for (lane, tag) in lanes {
            let lane_id = Some(lane);
            let mut clips: Vec<_> = doc_view::on_lane(doc, lane)
                .filter(|(_, clip)| studio.clip_has_sound(clip))
                .collect();
            clips.sort_by_key(|(id, clip)| (clip.start, *id));
            let mut held: Vec<(Recording, String)> = Vec::new();
            for (id, clip) in clips {
                let recording = Recording::of(id, clip);
                if held.iter().all(|(other, _)| *other != recording) {
                    let name = doc_view::media_of(doc, clip)
                        .map_or(clip.name.as_str(), |media| media.name.as_str());
                    held.push((recording, name.to_owned()));
                }
            }
            // With one track, all of it is the whole timeline.
            if several && held.len() > 1 {
                let name = tf("transcript.allOf", &[&tag]);
                voices.push((Voice { lane: lane_id, recording: None, name }, String::new()));
            }
            voices.extend(held.into_iter().map(|(recording, name)| {
                (Voice { lane: lane_id, recording: Some(recording), name }, tag.clone())
            }));
        }
        if voices.len() > 1 {
            let name = t("transcript.all");
            voices.insert(0, (Voice { lane: None, recording: None, name }, String::new()));
        }
        let names: Vec<String> = voices.iter().map(|(voice, _)| voice.name.clone()).collect();
        voices
            .into_iter()
            .map(|(mut voice, tag)| {
                if !tag.is_empty() && names.iter().filter(|name| **name == voice.name).count() > 1 {
                    voice.name = format!("{} · {tag}", voice.name);
                }
                voice
            })
            .collect()
    }

    /// Where the rest of `lane` plays, which nothing done to the recording
    /// read may cut into.
    fn others(&self, studio: &Studio, lane: Option<LaneId>) -> Vec<(f64, f64)> {
        let Some((lane, wanted)) = lane.zip(self.recording(studio, lane)) else {
            return Vec::new();
        };
        doc_view::on_lane(studio.doc(), lane)
            .filter(|(id, clip)| Recording::of(*id, clip) != wanted)
            .map(|(_, clip)| (doc_view::start_s(clip), doc_view::end_s(clip)))
            .collect()
    }

    /// The clips the page's words are of, in the order they play: what
    /// captions made from here are heard in. For the whole timeline, those
    /// of the tracks anything was heard on already; before anything was,
    /// the first track's, since the others are as likely music.
    pub fn clips(&self, studio: &Studio) -> Vec<String> {
        let (all, lane) = self.sounding(studio);
        let doc = studio.doc();
        let lanes: Vec<LaneId> = match lane {
            Some(lane) => vec![lane],
            None => {
                let mut heard = heard_lanes(studio, &list_rows(studio));
                heard.retain(|lane| all.iter().any(|(id, _)| id == lane));
                if heard.is_empty() {
                    heard.extend(all.first().map(|(id, _)| *id));
                }
                heard
            }
        };
        let wanted = self.recording(studio, lane);
        let mut clips: Vec<_> = lanes
            .into_iter()
            .flat_map(|lane| doc_view::on_lane(doc, lane))
            .filter(|(_, clip)| studio.clip_has_sound(clip))
            .filter(|(id, clip)| wanted.is_none_or(|wanted| Recording::of(*id, clip) == wanted))
            .map(|(id, clip)| (clip.start, id))
            .collect();
        clips.sort();
        clips.into_iter().map(|(_, id)| id.to_string()).collect()
    }

    /// Turns the page to the recording `clip` plays, on its track. Whether
    /// it has sound to turn to.
    pub fn show_sound_of(&self, studio: &Studio, clip: &str) -> bool {
        let Some((id, clip)) = doc_view::parse::<ItemId>(clip).zip(studio.clip(clip)) else {
            return false;
        };
        if !studio.clip_has_sound(clip) {
            return false;
        }
        let wanted = (Some(clip.lane), Some(Recording::of(id, clip)));
        if (self.lane.get(), self.recording.get()) != wanted {
            self.lane.set(wanted.0);
            self.recording.set(wanted.1);
            // The words chosen were another's.
            self.chosen.set(None);
        }
        true
    }

    /// `clip` pressed on the timeline: its words, also when it was the one
    /// selected already.
    pub fn clip_pressed(&self, studio: &Studio, clip: &str) {
        self.pressed.set(self.show_sound_of(studio, clip));
    }

    /// Where the sound read on `lane`, or anywhere, starts and ends.
    fn extent(&self, studio: &Studio, lane: Option<LaneId>) -> (f64, f64) {
        let wanted = self.recording(studio, lane);
        let lanes: Vec<LaneId> = match lane {
            Some(lane) => vec![lane],
            // Of what was heard: music running on is no silence of theirs.
            None => heard_lanes(studio, &list_rows(studio)),
        };
        lanes
            .into_iter()
            .flat_map(|lane| doc_view::on_lane(studio.doc(), lane))
            .filter(|(_, clip)| studio.clip_has_sound(clip))
            .filter(|(id, clip)| wanted.is_none_or(|wanted| Recording::of(*id, clip) == wanted))
            .fold((f64::MAX, 0.0_f64), |(from, to), (_, clip)| {
                let start = doc_view::start_s(clip);
                (from.min(start), to.max(start + doc_view::len_s(clip)))
            })
    }

    /// The captions the words are read from: those heard in what is read of
    /// `lane`, of the one caption track whose words are timed best - the one heard, not a
    /// translation of it. For the whole timeline, so for each track of
    /// sound.
    fn rows(&self, studio: &Studio, lane: Option<LaneId>) -> Vec<CaptionRow> {
        let doc = studio.doc();
        let all = list_rows(studio);
        let Some(lane) = lane else {
            let lanes = heard_lanes(studio, &all);
            if lanes.is_empty() {
                return best_timed(all);
            }
            return lanes
                .into_iter()
                .flat_map(|lane| self.rows(studio, Some(lane)))
                .collect();
        };
        let wanted = self.recording(studio, Some(lane));
        let mut rows = all;
        let heard = |row: &CaptionRow| {
            row.heard_in
                .and_then(|id| Some((id, doc.items.get(id)?)))
                .is_some_and(|(id, clip)| {
                    clip.lane == lane && wanted.is_none_or(|wanted| Recording::of(id, clip) == wanted)
                })
        };
        // Captions typed or read from a file were heard in no clip; with
        // nothing heard at all, theirs are the words.
        if rows.iter().any(|row| row.heard_in.is_some()) {
            rows.retain(heard);
        }
        best_timed(rows)
    }

    /// A word the drag under way came over, or left: the words chosen now,
    /// first and last. Every word between those is, so a drag through a
    /// silence or past a line's end leaves no holes.
    pub fn brush(&mut self, word: usize, on: bool) -> Option<(usize, usize)> {
        if on {
            self.over.insert(word);
        } else {
            self.over.remove(&word);
        }
        self.chosen.set(self.over.first().copied().zip(self.over.last().copied()));
        self.chosen.get()
    }

    /// The drag is over, and what it chose stays chosen.
    pub fn brushed(&mut self) {
        self.over.clear();
    }

    /// A drag begun: nothing is chosen but what it is over already.
    pub fn brush_begun(&mut self) -> Option<(usize, usize)> {
        self.chosen.set(self.over.first().copied().zip(self.over.last().copied()));
        self.chosen.get()
    }

    /// Applies one message.
    pub fn update(&mut self, msg: TranscriptMsg, studio: &mut Studio) {
        match msg {
            TranscriptMsg::Voice(index) => {
                let voices = self.voices(studio);
                if let Some(voice) = usize::try_from(index).ok().and_then(|i| voices.get(i)) {
                    self.lane.set(voice.lane);
                    self.recording.set(voice.recording);
                    self.chosen.set(None);
                }
            }
            TranscriptMsg::ByCaption(on) => self.by_caption = on,
            TranscriptMsg::View(view) => {
                self.view.set(Some(view));
                self.chosen.set(None);
            }
            TranscriptMsg::Select(a, b) => {
                self.chosen.set(usize::try_from(a.min(b)).ok().zip(usize::try_from(a.max(b)).ok()));
            }
            TranscriptMsg::Brushed { clicked } => {
                self.brushed();
                if clicked && let Some((word, _)) = self.chosen.get() {
                    self.update(TranscriptMsg::Seek(word as i32), studio);
                }
            }
            TranscriptMsg::SelectAll => {
                let count = self.read.borrow().words.len();
                self.chosen.set(count.checked_sub(1).map(|last| (0, last)));
            }
            TranscriptMsg::Seek(index) => {
                let at = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.read.borrow().words.get(i).map(|word| word.start));
                if let Some(at) = at {
                    studio.seek(at as f32);
                }
            }
            TranscriptMsg::Cut => {
                let span = self
                    .chosen
                    .get()
                    .and_then(|(a, b)| span_of(&self.read.borrow().words, a, b));
                if let Some(span) = span {
                    self.cut(studio, vec![span]);
                }
            }
            TranscriptMsg::CutGap(index) => {
                let gap = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.read.borrow().blocks.get(i).cloned());
                if let Some(Block::Gap(a, b)) = gap {
                    self.cut(studio, vec![(a, b)]);
                }
            }
            TranscriptMsg::Correct(text) => self.correct(studio, &text),
        }
    }

    /// The words chosen, a caption's at a time: the caption, its text, and
    /// the first and last of its words among them.
    fn chosen_parts(&self, studio: &Studio, words: &[Word]) -> Vec<(ItemId, String, usize, usize)> {
        let Some(chosen) = self.chosen.get().and_then(|(a, b)| words.get(a..=b)) else {
            return Vec::new();
        };
        let mut parts: Vec<(ItemId, String, usize, usize)> = Vec::new();
        let rows = list_rows(studio);
        for word in chosen {
            match parts.iter_mut().find(|(id, ..)| *id == word.caption) {
                Some((_, _, from, to)) => {
                    *from = (*from).min(word.nth);
                    *to = (*to).max(word.nth);
                }
                None => {
                    if let Some(row) = rows.iter().find(|row| row.id == word.caption) {
                        parts.push((row.id, row.text.clone(), word.nth, word.nth));
                    }
                }
            }
        }
        parts
    }

    /// The words chosen written as `text`, shared out among the captions
    /// they are in: see [`shared_out`]. Nothing is cut from the video.
    fn correct(&mut self, studio: &mut Studio, text: &str) {
        let parts = self.chosen_parts(studio, &self.read.borrow().words);
        if text.trim().is_empty() || parts.is_empty() {
            return;
        }
        let mut commands = Vec::new();
        let mut edits = Vec::new();
        let mut emptied = Vec::new();
        let said: Vec<String> = parts
            .iter()
            .map(|(_, was, from, to)| words_in(was, *from, *to).unwrap_or_default())
            .collect();
        for ((item, was, from, to), said) in parts.iter().zip(shared_out(text, &said)) {
            let Some(now) = with_words(was, *from, *to, &said) else {
                continue;
            };
            if now.trim().is_empty() {
                emptied.push(*item);
            } else if now != *was {
                edits.push(CaptionEdit::SetText { item: *item, text: now });
            }
        }
        if !edits.is_empty() {
            commands.push(Command::EditCaptions { edits });
        }
        if !emptied.is_empty() {
            commands.push(Command::RemoveClips { items: emptied, ripple: false });
        }
        self.chosen.set(None);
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

    /// Cuts these stretches out of every track that is not locked, and
    /// puts the playhead where the first one was.
    fn cut(&mut self, studio: &mut Studio, spans: Vec<(f64, f64)>) {
        let (lanes, lane) = self.sounding(studio);
        let locked: Vec<LaneId> = doc_view::lanes(studio.doc())
            .into_iter()
            .filter(|id| studio.locked(&id.to_string()))
            .collect();
        let read = match lane {
            Some(lane) => vec![lane],
            None => lanes.into_iter().map(|(id, _)| id).collect(),
        };
        if !read.is_empty() && read.iter().all(|lane| locked.contains(lane)) {
            studio.notify(&t("transcript.locked"), true);
            return;
        }
        let others = self.others(studio, lane);
        let spans = without(spans, &others);
        let ranges: Vec<(Tick, Tick)> = spans
            .iter()
            .filter_map(|(a, b)| Some((Tick::from_display_seconds(*a)?, Tick::from_display_seconds(*b)?)))
            .collect();
        let at = spans.iter().map(|(a, _)| *a).fold(f64::MAX, f64::min);
        studio.pause();
        studio.apply(Command::CutRanges { ranges, keep: locked });
        self.chosen.set(None);
        if at < f64::MAX {
            studio.seek(at as f32);
        }
        // The clip read from was cut, and may have left the selection with
        // that: the page stays with its words.
        self.pressed.set(true);
    }

    /// Reads the transcript off the timeline and shows it. Called while
    /// the Captions page is up; `on_caption` when what is selected on the
    /// timeline is captions.
    pub fn publish(&self, app: &crate::ui::App, studio: &Studio, on_caption: bool) {
        use slint::{ComponentHandle, ModelRc, VecModel};
        let page = app.global::<crate::ui::Transcript>();
        // A caption selected since the last time: its words, on the track
        // it was heard on.
        let picked = if on_caption { &studio.selection[..] } else { &[] };
        let caption_picked = *self.picked.borrow() != picked;
        if caption_picked {
            *self.picked.borrow_mut() = picked.to_vec();
            if let Some(first) = picked.first() {
                self.view.set(None);
                let doc = studio.doc();
                let heard = list_rows(studio)
                    .iter()
                    .find(|row| row.id.to_string() == *first)
                    .and_then(|row| row.heard_in)
                    .and_then(|id| Some((id, doc.items.get(id)?)));
                if let Some((id, clip)) = heard {
                    self.lane.set(Some(clip.lane));
                    self.recording.set(Some(Recording::of(id, clip)));
                } else {
                    self.show_all();
                }
            }
        }
        // Clips selected since: the words of the first with sound, or of
        // everything when none has any or nothing is selected.
        let pressed = self.pressed.take();
        if *self.selected.borrow() != studio.selection {
            *self.selected.borrow_mut() = studio.selection.clone();
            if !pressed
                && !on_caption
                && !studio.selection.iter().any(|id| self.show_sound_of(studio, id))
            {
                self.show_all();
            }
        }
        let lane = self.sounding(studio).1;
        let now = {
            let words = words_of(&self.rows(studio, lane));
            let (from, to) = self.extent(studio, lane);
            let blocks = blocks_of(&words, from, to, self.by_caption, &self.others(studio, lane));
            Read { words, blocks }
        };
        // The caption clicked stands out among its recording's words.
        if caption_picked && !picked.is_empty() {
            self.chosen.set(words_of_captions(&now.words, picked));
        }
        let voices = self.voices(studio);
        let names: Vec<slint::SharedString> =
            voices.iter().map(|voice| voice.name.as_str().into()).collect();
        if slint::Model::iter(&page.get_voices()).ne(names.iter().cloned()) {
            page.set_voices(ModelRc::new(VecModel::from(names)));
        }
        let read = self.recording(studio, lane);
        page.set_voice(
            voices
                .iter()
                .position(|voice| voice.lane == lane && voice.recording == read)
                .or_else(|| voices.iter().position(|voice| lane.is_none() || voice.lane == lane))
                .map_or(-1, |row| row as i32),
        );
        page.set_by_caption(self.by_caption);
        page.set_ready(!now.words.is_empty());
        page.set_view(self.view.get().unwrap_or(View::Words) as i32);
        let chosen = self.chosen.get().filter(|(_, b)| *b < now.words.len());
        page.set_from(chosen.map_or(-1, |(a, _)| a as i32));
        page.set_to(chosen.map_or(-1, |(_, b)| b as i32));
        let words = chosen.map_or(&[][..], |(a, b)| &now.words[a..=b]);
        page.set_selected_text(
            words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .into(),
        );
        // Taken when the edit opens, so it is left alone while one is open.
        if !page.get_editing() {
            let lines: Vec<String> = self
                .chosen_parts(studio, &now.words)
                .iter()
                .filter_map(|(_, text, from, to)| words_in(text, *from, *to))
                .collect();
            // As running text: where a caption breaks its lines, and where
            // one ends, is not what is being edited.
            page.set_edit_text(
                lines.join(" ").split_whitespace().collect::<Vec<_>>().join(" ").into(),
            );
        }
        // The words are drawn again only when they change, not with every
        // frame of playback.
        if *self.read.borrow() == now {
            return;
        }
        page.set_editing(false);
        page.set_blocks(ModelRc::new(VecModel::from(
            now.blocks
                .iter()
                .map(|block| match block {
                    Block::Gap(a, b) => TranscriptBlock {
                        gap: true,
                        label: tf("transcript.gap", &[&format!("{:.1}", b - a)]).into(),
                        words: ModelRc::default(),
                        next: now.words.iter().position(|word| word.start >= b - 1e-6).unwrap_or(now.words.len())
                            as i32,
                    },
                    Block::Words(range) => TranscriptBlock {
                        gap: false,
                        label: Default::default(),
                        words: ModelRc::new(VecModel::from(
                            range
                                .clone()
                                .map(|index| TranscriptWord {
                                    index: index as i32,
                                    text: now.words[index].text.as_str().into(),
                                    start: now.words[index].start as f32,
                                    // Lit until the next one starts, so the
                                    // light does not blink between words.
                                    end: now
                                        .words
                                        .get(index + 1)
                                        .map_or(now.words[index].end, |next| {
                                            next.start.min(now.words[index].end + GAP)
                                        }) as f32,
                                })
                                .collect::<Vec<_>>(),
                        )),
                        next: 0,
                    },
                })
                .collect::<Vec<_>>(),
        )));
        *self.read.borrow_mut() = now;
    }
}

/// The tracks of sound these captions were heard on.
fn heard_lanes(studio: &Studio, rows: &[CaptionRow]) -> Vec<LaneId> {
    let doc = studio.doc();
    let mut lanes: Vec<LaneId> = Vec::new();
    for clip in rows.iter().filter_map(|row| doc.items.get(row.heard_in?)) {
        if !lanes.contains(&clip.lane) {
            lanes.push(clip.lane);
        }
    }
    lanes
}

/// The rows of the one caption track whose words are timed best.
fn best_timed(mut rows: Vec<CaptionRow>) -> Vec<CaptionRow> {
    let mut tracks: Vec<(LaneId, usize)> = Vec::new();
    for row in &rows {
        let timed = row.words.iter().filter(|word| word.start.is_some()).count();
        match tracks.iter_mut().find(|(id, _)| *id == row.lane) {
            Some((_, count)) => *count += timed,
            None => tracks.push((row.lane, timed)),
        }
    }
    let best = tracks.iter().map(|(_, count)| *count).max();
    let track = tracks.iter().find(|(_, count)| Some(*count) == best).map(|(id, _)| *id);
    rows.retain(|row| Some(row.lane) == track);
    rows
}

/// Where the words `from..=to` of `text` begin and end, in characters.
fn span_in(text: &str, from: usize, to: usize) -> Option<(usize, usize)> {
    let spans = word_spans(text);
    Some((spans.get(from)?.1 as usize, spans.get(to)?.2 as usize))
}

/// The words `from..=to` of `text` as they stand in it.
fn words_in(text: &str, from: usize, to: usize) -> Option<String> {
    let (a, b) = span_in(text, from, to)?;
    Some(text.chars().skip(a).take(b.saturating_sub(a)).collect())
}

/// `text` with its words `from..=to` written `said`, the rest as it was;
/// with nothing said they go, and the space they left with them.
fn with_words(text: &str, from: usize, to: usize, said: &str) -> Option<String> {
    let (a, b) = span_in(text, from, to)?;
    let head: String = text.chars().take(a).collect();
    let tail: String = text.chars().skip(b).collect();
    Some(if said.is_empty() {
        format!("{}{}", head, tail.trim_start()).trim().to_owned()
    } else {
        format!("{head}{said}{tail}")
    })
}

/// The words of `text`, each with the space before it.
fn spaced(text: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        let word = rest.trim_start();
        if word.is_empty() {
            return out;
        }
        let space = &rest[..rest.len() - word.len()];
        let end = word.find(char::is_whitespace).unwrap_or(word.len());
        out.push((space, &word[..end]));
        rest = &word[end..];
    }
}

/// `text`, typed over the captions' `parts` read as one, given back to
/// each: a word still there stays in its caption, with the space or the
/// line break before it, and a new one goes where the word it was typed
/// over was, or with the word before it.
fn shared_out(text: &str, parts: &[String]) -> Vec<String> {
    let old: Vec<(usize, &str, &str)> = parts
        .iter()
        .enumerate()
        .flat_map(|(part, said)| spaced(said).into_iter().map(move |(space, word)| (part, space, word)))
        .collect();
    let new: Vec<&str> = text.split_whitespace().collect();
    // The longest run of words the two have in common, in order.
    let (n, m) = (old.len(), new.len());
    let mut common = vec![vec![0_usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            common[i][j] = if old[i].2 == new[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut kept: Vec<Option<usize>> = vec![None; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i].2 == new[j] {
            kept[j] = Some(i);
            i += 1;
            j += 1;
        } else if common[i + 1][j] >= common[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let mut out = vec![String::new(); parts.len()];
    // The first old word not yet spoken for, and where the next kept one is.
    let mut free = 0;
    let mut last = None;
    for (j, word) in new.iter().enumerate() {
        let at = match kept[j] {
            Some(at) => at,
            None => {
                let until = kept[j..].iter().flatten().next().copied().unwrap_or(n);
                if free < until {
                    free
                } else {
                    last.unwrap_or(until).min(n.saturating_sub(1))
                }
            }
        };
        let Some((part, space, _)) = old.get(at) else {
            break;
        };
        let said = &mut out[*part];
        if !said.is_empty() {
            // The break there was, when it is this caption's own.
            said.push_str(if space.is_empty() || last == Some(at) { " " } else { space });
        }
        said.push_str(word);
        free = free.max(at + 1);
        last = Some(at);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(times: &[(f64, f64, u64)]) -> Vec<Word> {
        times
            .iter()
            .enumerate()
            .map(|(nth, (start, end, caption))| Word {
                text: format!("w{nth}"),
                start: *start,
                end: *end,
                caption: format!("c{caption}").parse().unwrap_or_else(|_| panic!("an id")),
                nth,
            })
            .collect()
    }

    #[test]
    fn a_silence_shows_as_a_gap_before_between_and_after_the_words() {
        let said = words(&[(0.5, 1.0, 1), (1.1, 1.5, 1), (3.0, 3.5, 2)]);
        assert_eq!(
            blocks_of(&said, 0.0, 4.5, false, &[]),
            vec![
                Block::Gap(0.0, 0.5),
                Block::Words(0..2),
                Block::Gap(1.5, 3.0),
                Block::Words(2..3),
                Block::Gap(3.5, 4.5),
            ]
        );
    }

    #[test]
    fn where_another_recording_plays_is_no_gap_and_is_not_cut() {
        let said = words(&[(0.0, 1.0, 1), (9.0, 10.0, 2)]);
        // Another clip from 2 to 8 on the same track.
        assert_eq!(
            blocks_of(&said, 0.0, 10.0, false, &[(2.0, 8.0)]),
            vec![Block::Words(0..1), Block::Gap(1.0, 2.0), Block::Gap(8.0, 9.0), Block::Words(1..2)]
        );
        assert_eq!(without(vec![(0.0, 10.0)], &[(2.0, 8.0)]), vec![(0.0, 2.0), (8.0, 10.0)]);
        assert_eq!(without(vec![(3.0, 4.0)], &[(2.0, 8.0)]), vec![]);
        assert_eq!(without(vec![(0.0, 1.0)], &[(2.0, 8.0)]), vec![(0.0, 1.0)]);
    }

    #[test]
    fn read_by_caption_each_caption_is_a_line() {
        let said = words(&[(0.0, 0.5, 1), (0.6, 1.0, 1), (1.1, 1.5, 2)]);
        assert_eq!(blocks_of(&said, 0.0, 1.5, false, &[]), vec![Block::Words(0..3)]);
        assert_eq!(
            blocks_of(&said, 0.0, 1.5, true, &[]),
            vec![Block::Words(0..2), Block::Words(2..3)]
        );
        assert!(blocks_of(&[], 0.0, 9.0, true, &[]).is_empty());
    }

    #[test]
    fn a_word_cut_takes_the_breath_after_it_but_not_a_pause() {
        let said = words(&[(0.0, 0.5, 1), (0.7, 1.0, 1), (3.0, 3.5, 2)]);
        assert_eq!(span_of(&said, 0, 0), Some((0.0, 0.7)));
        assert_eq!(span_of(&said, 0, 1), Some((0.0, 1.0)));
        assert_eq!(span_of(&said, 0, 9), None);
    }

    #[test]
    fn a_caption_clicked_is_all_its_words_and_no_others() {
        let said = words(&[(0.0, 0.4, 1), (0.5, 0.9, 2), (1.0, 1.4, 2)]);
        assert_eq!(words_of_captions(&said, &["c2".to_owned()]), Some((1, 2)));
        assert_eq!(words_of_captions(&said, &["c1".to_owned()]), Some((0, 0)));
        assert_eq!(words_of_captions(&said, &[]), None);
    }

    #[test]
    fn a_drag_chooses_every_word_between_its_ends() {
        let mut page = Transcript::default();
        assert_eq!(page.brush(4, true), Some((4, 4)));
        assert_eq!(page.brush(7, true), Some((4, 7)));
        assert_eq!(page.brush(7, false), Some((4, 4)));
        page.brushed();
        assert_eq!(page.chosen.get(), Some((4, 4)));
        // The next one starts afresh.
        assert_eq!(page.brush(1, true), Some((1, 1)));
    }

    #[test]
    fn words_are_corrected_where_they_stand() {
        assert_eq!(with_words("pick, uh  this", 1, 1, "a").as_deref(), Some("pick, a  this"));
        assert_eq!(with_words("pick, uh  this", 0, 1, "choose").as_deref(), Some("choose  this"));
        assert_eq!(with_words("pick uh this", 1, 1, "").as_deref(), Some("pick this"));
        assert_eq!(with_words("one", 0, 0, "").as_deref(), Some(""));
        assert_eq!(with_words("one", 3, 3, "x"), None);
        assert_eq!(words_in("pick, uh  this", 1, 2).as_deref(), Some("uh  this"));
    }

    #[test]
    fn words_edited_over_several_captions_go_back_to_each() {
        let parts = ["Hello to\nyou".to_owned(), "all my friends".to_owned()];
        let share = |text| shared_out(text, &parts);
        assert_eq!(share("Hello to you all my friends"), ["Hello to\nyou", "all my friends"]);
        // A word written another way, one put in, and some taken out.
        assert_eq!(share("Hi to you all our friends"), ["Hi to\nyou", "all our friends"]);
        assert_eq!(share("Hello to you all my dear friends"), ["Hello to\nyou", "all my dear friends"]);
        assert_eq!(share("Hello to you friends"), ["Hello to\nyou", "friends"]);
        assert_eq!(share("all my friends"), ["", "all my friends"]);
        assert_eq!(share("Hello to you all my friends today"), ["Hello to\nyou", "all my friends today"]);
        assert_eq!(shared_out("now", &[String::new()]), [""]);
    }
}
