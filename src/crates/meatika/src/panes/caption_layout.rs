// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! How captions are set out: so many words a line, so many lines on the
//! screen at once, and no line wider than there is room for.
//!
//! The words are measured in the face and at the size they are drawn in,
//! so what is asked for is what is seen: a caption with more words than
//! its lines hold becomes two captions, never a taller one.

use std::collections::{HashMap, HashSet};

use meatika_doc::commands::{CaptionEdit, Command};
use meatika_doc::model::{CaptionLook, Content, LaneId, Title};
use meatika_host::captions::{CaptionRow, Heard, HeardWord, Layout};
use meatika_speech::words::{Word, captions_measured};

use crate::doc_view;
use crate::panes::captions::list_rows;
use crate::studio::Studio;

/// How much of the frame's width a line may take, where the captions have
/// no width of their own.
const ROOM: f64 = 0.9;
/// A layout's characters are Latin ones: about half an em each.
const LETTER: f64 = 0.5;
/// Captions this near each other, in seconds, are one run of speech, and
/// are set out as one.
const TOGETHER: f64 = 0.6;
/// The shortest a caption is cut to, in seconds.
const SHORTEST: f64 = 0.04;

/// The layout to set captions out in, and how long each of their words is
/// in the layout's own characters.
pub struct Measured {
    pub layout: Layout,
    lengths: HashMap<String, usize>,
}

impl Measured {
    /// `layout` for `words` drawn in `title`'s look at `scale` times its
    /// size: its lines no longer than the captions' width, or the frame's.
    pub fn of<'a>(
        studio: &Studio,
        title: &Title,
        scale: f64,
        layout: Layout,
        words: impl IntoIterator<Item = &'a str>,
    ) -> Measured {
        let unique: Vec<&str> = words
            .into_iter()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let (width, height) = studio.output_size();
        let aspect = f64::from(width.max(1)) / f64::from(height.max(1));
        let letter = title.font_size.max(0.005) * LETTER;
        let widths = studio
            .host
            .titles
            .word_widths(studio.doc(), title, &unique)
            .unwrap_or_default();
        // A space counts as one character; one set wider is the word's.
        let space = widths.last().map_or(0.0, |space| f64::from(*space));
        let wider = (space / letter - 1.0).max(0.0);
        let lengths = unique
            .iter()
            .zip(&widths)
            .map(|(word, wide)| {
                let length = (f64::from(*wide) / letter + wider).round() as usize;
                ((*word).to_owned(), length.max(1))
            })
            .collect();
        Measured {
            layout: Layout {
                chars_per_line: layout
                    .chars_per_line
                    .min(room(title, scale, aspect, letter)),
                ..layout
            },
            lengths,
        }
    }

    fn length(&self, word: &str) -> usize {
        self.lengths
            .get(word)
            .copied()
            .unwrap_or_else(|| word.chars().count())
    }

    /// `words` as captions, each its text with its lines broken.
    pub fn cut(&self, words: &[Word]) -> Vec<meatika_speech::transcribe::Segment> {
        captions_measured(words, self.layout, &|word| self.length(word))
    }
}

/// How many of a layout's characters, each `letter` of the frame's height
/// wide, a line has room for.
fn room(title: &Title, scale: f64, aspect: f64, letter: f64) -> u32 {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let (own, air) = if title.max_width > 0.0 {
        // The box is the captions' own width, plate and all; and what is
        // set in it is never wider than the frame.
        (title.max_width.min(1.0 / scale), 0.0)
    } else {
        let air = if title.plate.is_some() {
            2.0 * title.plate_padding_x
        } else {
            0.0
        };
        (ROOM / scale, air)
    };
    // Lengths are rounded to whole characters, so a little is kept back.
    ((own * aspect - air) * 0.98 / letter).floor().max(1.0) as u32
}

/// Lines as they were said, set out in `layout` for `title`'s look: a line
/// longer than a screen holds becomes several, each with its own words'
/// time. One whose words have no times is kept as it is.
pub fn laid(studio: &Studio, title: &Title, layout: Layout, heard: Vec<Heard>) -> Vec<Heard> {
    let measured = Measured::of(
        studio,
        title,
        1.0,
        layout,
        heard
            .iter()
            .flat_map(|line| &line.words)
            .map(|word| word.text.trim()),
    );
    heard
        .into_iter()
        .flat_map(|line| {
            if line.words.is_empty() {
                return vec![line];
            }
            let words: Vec<Word> = line
                .words
                .iter()
                .map(|word| Word {
                    start: word.start,
                    end: word.end,
                    text: word.text.clone(),
                    confidence: 1.0,
                    keyword: word.keyword,
                })
                .collect();
            let mut cut: Vec<Heard> = measured.cut(&words).into_iter().map(heard_of).collect();
            // Up for as long as the line was.
            if let Some(last) = cut.last_mut() {
                last.end = last.end.max(line.end);
            }
            cut
        })
        .collect()
}

/// A caption cut from what was heard, with its words.
pub fn heard_of(segment: meatika_speech::transcribe::Segment) -> Heard {
    Heard {
        start: segment.start,
        end: segment.end,
        text: segment.text,
        words: segment
            .words
            .into_iter()
            .map(|word| HeardWord {
                start: word.start,
                end: word.end,
                text: word.text,
                keyword: word.keyword,
            })
            .collect(),
    }
}

/// How large the captions of a lane are drawn: its first one's scale.
pub fn scale_of(studio: &Studio, lane: LaneId) -> f64 {
    doc_view::on_lane(studio.doc(), lane)
        .find(|(_, item)| matches!(item.content, Content::Title(_)))
        .map_or(1.0, |(_, item)| item.picture.scale.value)
}

/// The edits that set the captions of `lane` out in `layout`, drawn in
/// `title`'s look at `scale`. None when they are set out so already.
pub fn recut(
    studio: &Studio,
    lane: LaneId,
    title: &Title,
    scale: f64,
    layout: Layout,
) -> Vec<CaptionEdit> {
    let rows: Vec<CaptionRow> = list_rows(studio)
        .into_iter()
        .filter(|row| row.lane == lane && !row.words.is_empty())
        .collect();
    let measured = Measured::of(
        studio,
        title,
        scale,
        layout,
        rows.iter()
            .flat_map(|row| &row.words)
            .map(|word| word.text.as_str()),
    );
    // One run of speech at a time: captions of one clip, with no silence
    // to speak of between them.
    rows.chunk_by(|a, b| a.heard_in == b.heard_in && b.start - a.end < TOGETHER)
        .flat_map(|run| run_edits(run, &measured))
        .collect()
}

/// A caption's words, each with a time: its own where it was heard, or its
/// share of the caption's by how long it is written.
fn timed(row: &CaptionRow) -> Vec<Word> {
    let letters = |text: &str| text.chars().count() as f64 + 1.0;
    let whole: f64 = row.words.iter().map(|word| letters(&word.text)).sum();
    let long = (row.end - row.start).max(0.0);
    let mut said = 0.0;
    row.words
        .iter()
        .map(|word| {
            let share = |at: f64| row.start + long * at / whole.max(1.0);
            let (from, to) = (share(said), share(said + letters(&word.text)));
            said += letters(&word.text);
            let start = word.start.unwrap_or(from).clamp(row.start, row.end);
            Word {
                start,
                end: word.end.unwrap_or(to).clamp(start, row.end.max(start)),
                text: word.text.clone(),
                confidence: 1.0,
                keyword: word.keyword,
            }
        })
        .collect()
}

/// The edits that set out one run of captions.
fn run_edits(run: &[CaptionRow], measured: &Measured) -> Vec<CaptionEdit> {
    let words: Vec<Word> = run.iter().flat_map(timed).collect();
    // Typed, not heard: up for as long as they were made, and only what a
    // screen holds divides them.
    let typed = run
        .iter()
        .flat_map(|row| &row.words)
        .all(|word| word.start.is_none());
    let cut = if typed {
        let layout = Layout {
            max_seconds: 3600.0,
            ..measured.layout
        };
        captions_measured(&words, layout, &|word| measured.length(word))
    } else {
        measured.cut(&words)
    };
    let counts = |texts: &mut dyn Iterator<Item = &str>| -> Vec<usize> {
        let mut at = 0;
        texts
            .map(|text| {
                at += text.split_whitespace().count();
                at
            })
            .collect()
    };
    // Where the captions end, counted in words: those there and those
    // wanted. Between two ends they share, each stretch stands alone.
    let held = counts(&mut run.iter().map(|row| row.text.as_str()));
    let wanted = counts(&mut cut.iter().map(|segment| segment.text.as_str()));
    let (mut row, mut piece, mut word) = (0, 0, 0);
    let mut edits = Vec::new();
    while row < run.len() && piece < cut.len() {
        let (mut rows, mut pieces) = (row + 1, piece + 1);
        while held[rows - 1] != wanted[pieces - 1] {
            if held[rows - 1] < wanted[pieces - 1] {
                rows += 1;
            } else {
                pieces += 1;
            }
            if rows > run.len() || pieces > cut.len() {
                return edits;
            }
        }
        let first = &run[row];
        let end = held[rows - 1];
        for _ in row + 1..rows {
            edits.push(CaptionEdit::Merge { item: first.id });
        }
        let text = cut[piece..pieces]
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let was = run[row..rows]
            .iter()
            .map(|row| row.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        if text != was {
            edits.push(CaptionEdit::SetText {
                item: first.id,
                text,
            });
        }
        // From the last back, so each cut is made in the caption that
        // keeps the first's name.
        let mut last = run[rows - 1].end;
        for at in wanted[piece..pieces - 1].iter().rev() {
            let said = words[*at].start;
            if said - first.start > SHORTEST && last - said > SHORTEST {
                edits.push(CaptionEdit::Split {
                    item: first.id,
                    at_word: at - word,
                });
                last = said;
            }
        }
        (row, piece, word) = (rows, pieces, end);
    }
    edits
}

/// Whether a caption of `lane` runs past the frame's sides, drawn at
/// `scale`, or is broken into more lines than it was written in.
fn overflows(studio: &Studio, lane: LaneId, title: &Title, scale: f64) -> bool {
    let rows = list_rows(studio);
    let rows: Vec<&CaptionRow> = rows.iter().filter(|row| row.lane == lane).collect();
    let widest = Layout {
        chars_per_line: 200,
        ..Layout::SHORT
    };
    let measured = Measured::of(
        studio,
        title,
        scale,
        widest,
        rows.iter()
            .flat_map(|row| &row.words)
            .map(|word| word.text.as_str()),
    );
    let most = measured.layout.chars_per_line as usize;
    rows.iter().flat_map(|row| row.text.lines()).any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let long: usize = words.iter().map(|word| measured.length(word)).sum();
        words.len() > 1 && long + words.len() - 1 > most
    })
}

/// What keeps the captions of `lane` inside the frame once they are drawn
/// at `scale`: fewer words at once, and a box no wider than the frame.
pub fn refit(studio: &Studio, lane: LaneId, scale: f64, layout: Layout) -> Vec<Command> {
    let Some(mut look) = studio
        .doc()
        .lanes
        .get(lane)
        .and_then(|l| l.captions.clone())
    else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    if overflows(studio, lane, &look.title, scale) {
        let edits = recut(studio, lane, &look.title, scale, layout);
        let edit = Command::EditCaptions { edits };
        if !matches!(&edit, Command::EditCaptions { edits } if edits.is_empty())
            && doc_view::preview(&studio.document, &edit).is_some()
        {
            commands.push(edit);
        }
    }
    if look.title.max_width * scale > 1.0 {
        look.title.max_width = 1.0 / scale;
        commands.push(Command::SetCaptionLook {
            lane,
            look: Some(look),
        });
    }
    commands
}

/// The captions of each lane set out in `layout`, in the look beside it,
/// as one step: the words, then the look over them.
pub fn set_out(studio: &mut Studio, lanes: Vec<(LaneId, CaptionLook)>, layout: Layout) {
    let mut commands = Vec::new();
    for (lane, look) in lanes {
        let scale = scale_of(studio, lane);
        let edits = recut(studio, lane, &look.title, scale, layout);
        if !edits.is_empty() {
            let edit = Command::EditCaptions { edits };
            // Captions that cannot be cut - two words said at once - keep
            // their words as they are, and take the look all the same.
            if doc_view::preview(&studio.document, &edit).is_some() {
                commands.push(edit);
            } else {
                log::warn!("captions: a lane could not be set out again");
            }
        }
        if studio
            .doc()
            .lanes
            .get(lane)
            .and_then(|l| l.captions.as_ref())
            != Some(&look)
        {
            commands.push(Command::SetCaptionLook {
                lane,
                look: Some(look),
            });
        }
    }
    if commands.is_empty() {
        return;
    }
    // The one caption selected, and whether it was up at the playhead.
    let now = f64::from(studio.playhead);
    let up = |row: &CaptionRow| row.start <= now && now < row.end;
    let held = match studio.selection.as_slice() {
        [id] => list_rows(studio)
            .into_iter()
            .find(|row| row.id.to_string() == *id)
            .map(|row| (row.lane, up(&row))),
        _ => None,
    };
    studio.apply(Command::Batch { commands });
    // It may since be joined to another, or cut before the playhead: the
    // one there now is the one being worked on.
    if let Some((lane, was_up)) = held
        && (was_up || studio.selection.is_empty())
    {
        let rows = list_rows(studio);
        let mut on = rows.iter().filter(|row| row.lane == lane);
        let near = on.clone().find(|row| up(row)).or_else(|| on.next());
        studio.selection = near.map(|row| row.id.to_string()).into_iter().collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meatika_host::captions::CaptionWord;

    fn row(id: u32, start: f64, text: &str) -> CaptionRow {
        let words = text
            .split_whitespace()
            .enumerate()
            .map(|(at, word)| CaptionWord {
                text: word.to_owned(),
                start: Some(start + at as f64 * 0.3),
                end: Some(start + at as f64 * 0.3 + 0.25),
                keyword: false,
            })
            .collect::<Vec<_>>();
        CaptionRow {
            id: format!("c{id}").parse().unwrap_or_else(|_| panic!("an id")),
            lane: "t1".parse().unwrap_or_else(|_| panic!("a lane")),
            start,
            end: start + words.len() as f64 * 0.3,
            text: text.to_owned(),
            words,
            heard_in: None,
        }
    }

    fn measured(words: u32, lines: u32) -> Measured {
        Measured {
            layout: Layout {
                chars_per_line: 200,
                lines,
                words_per_line: Some(words),
                max_seconds: 7.0,
            },
            lengths: HashMap::new(),
        }
    }

    #[test]
    fn more_words_than_the_lines_hold_become_more_captions_not_more_lines() {
        let run = [row(1, 0.0, "one two three four five six")];
        let edits = run_edits(&run, &measured(2, 1));
        let id = run[0].id;
        assert_eq!(
            edits,
            [
                CaptionEdit::Split {
                    item: id,
                    at_word: 4
                },
                CaptionEdit::Split {
                    item: id,
                    at_word: 2
                },
            ]
        );
        // Two lines of two: a caption of four words, or two of three.
        let edits = run_edits(&run, &measured(2, 2));
        assert_eq!(
            edits
                .iter()
                .filter(|e| matches!(e, CaptionEdit::Split { .. }))
                .count(),
            1
        );
        assert!(matches!(&edits[0], CaptionEdit::SetText { text, .. } if text.contains('\n')));
    }

    #[test]
    fn a_typed_caption_is_not_cut_for_being_up_long() {
        let mut long = row(1, 0.0, "New caption");
        long.end = 30.0;
        for word in &mut long.words {
            (word.start, word.end) = (None, None);
        }
        assert!(run_edits(&[long], &measured(4, 2)).is_empty());
    }

    #[test]
    fn a_word_each_is_joined_again_when_more_are_asked_for() {
        let run = [
            row(1, 0.0, "one"),
            row(2, 0.3, "two"),
            row(3, 0.6, "three"),
            row(4, 0.9, "four"),
        ];
        let edits = run_edits(&run, &measured(4, 1));
        assert_eq!(edits, vec![CaptionEdit::Merge { item: run[0].id }; 3]);
        assert!(
            run_edits(&run, &measured(1, 1)).is_empty(),
            "set out so already"
        );
    }

    #[test]
    fn a_line_has_less_room_the_larger_it_is_drawn_and_the_narrower_its_box() {
        let mut title = Title {
            font_size: 0.05,
            ..Title::default()
        };
        let tall = |title: &Title, scale| room(title, scale, 9.0 / 16.0, 0.025);
        assert_eq!(tall(&title, 1.0), 19);
        assert_eq!(tall(&title, 2.0), 9);
        title.max_width = 0.4;
        assert_eq!(tall(&title, 1.0), 8);
        title.max_width = 0.01;
        assert_eq!(tall(&title, 1.0), 1);
    }
}
