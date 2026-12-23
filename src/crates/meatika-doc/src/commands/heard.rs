// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Captions stay with the moments they were heard.
//!
//! A caption placed from what a clip said is [heard](Heard) in it: it
//! names the clip and the source ticks its whole content spans. After
//! every command, inside the same step, one pass places each such caption
//! again where its clip now plays those moments, so no command has to
//! know about captions:
//!
//! - The clip moved, or moved by a ripple: its captions move with it.
//! - The clip trimmed: a caption whose moments the window no longer
//!   shows is kept hidden in the clip (its `unheard`), and comes back
//!   when a trim shows them again; one the trim cuts through is cut with
//!   its words, as trimming a caption by hand cuts it.
//! - The clip played at another speed, constant or drawn: its captions
//!   and their words are timed again through the clip's time map.
//! - The clip split: each caption goes with the half that plays its
//!   middle.
//! - The clip taken away: its captions go in the same step.
//!
//! A caption the command itself moved or trimmed while its clip stayed
//! where it was has been placed by hand: it stays where it was put, and
//! is heard from then on at the moments it now sits over, so moving the
//! clip still takes it along at its new distance. One put past the clip's
//! window *hangs* from it: it keeps the moments the clip would play there
//! were it longer, and goes on moving with it whole, never cut by the
//! window. Its text can change and it stays heard.
//!
//! A caption nobody heard - typed, from a script, a subtitle file or a
//! copy - is mapped to the sound under it all the same (see
//! [`sound_under`]), when it is placed, when it is moved, and at the
//! latest when that sound is edited, so every caption follows its audio.
//! One whose words were never timed is the user's own writing: it stays
//! on the timeline when its clip is taken away, mapped to nothing.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{Content, Heard, Item, ItemId, LaneId, Model, TimeCurve, TimeMap, TimedWord};
use crate::time::{TICKS_PER_SECOND, Tick, TickLen};

use super::place::{is_free, is_sound_clip, lanes};
use super::{CommandError, Ed};

/// How far a caption may be from where its clip plays its moments and
/// still be where it was heard: a millisecond, well inside a frame, for
/// the rounding of a time map's inverse.
const NEAR: i64 = TICKS_PER_SECOND / 1000;

/// Where a caption heard in `clip` over `[start, start + len)` on `lane`
/// was heard, as [`Heard`] keeps it: `None` when the clip is not one
/// that cuts a file in the lane's sequence, or the caption does not lie
/// inside the window it shows.
pub(crate) fn heard_at(
    m: &Model,
    clip: ItemId,
    lane: LaneId,
    start: Tick,
    len: TickLen,
) -> Option<Heard> {
    let item = m.items.get(clip)?;
    map_of(item)?;
    let sequence = |lane: LaneId| m.lanes.get(lane).map(|lane| lane.sequence);
    if sequence(lane)? != sequence(item.lane)? {
        return None;
    }
    let end = start.get().checked_add(len.get())?;
    let clip_end = item.end()?.get();
    if start.get() < item.start.get() || end > clip_end {
        return None;
    }
    moments(m, clip, start, len)
}

/// The moments a clip plays over `[start, start + len)`, or would were
/// its window longer.
fn moments(m: &Model, clip: ItemId, start: Tick, len: TickLen) -> Option<Heard> {
    let item = m.items.get(clip)?;
    let map = map_of(item)?;
    let end = start.get().checked_add(len.get())?;
    let from = source(map, content_at(item, start.get()))?;
    let to = source(map, content_at(item, end))?;
    let (from, to) = (Tick::new(from.round() as i64), Tick::new(to.round() as i64));
    (from != to).then_some(Heard { clip, from, to })
}

/// Whether a clip is heard: it cuts a file with sound, and neither it
/// nor its lane is silenced.
fn sounds(m: &Model, item: &Item) -> bool {
    let Content::Media(cut) = &item.content else {
        return false;
    };
    is_sound_clip(m, item)
        || (m.media.get(cut.media).is_some_and(|media| media.has_sound)
            && !item.sound.muted
            && m.lanes.get(item.lane).is_some_and(|lane| !lane.muted))
}

/// The clip whose sound a caption on `lane` over `[start, start + len)`
/// is laid to: one that plays under half of it or more. Of several, one
/// on the lane the captions beside it are heard in, then the one under
/// most of it, then a sound clip before a video, then the shorter, as a
/// voice is beside the music under it.
fn sound_under(m: &Model, lane: LaneId, start: Tick, len: TickLen) -> Option<Heard> {
    let end = start.get().checked_add(len.get())?;
    let sequence = m.lanes.get(lane)?.sequence;
    let index = m.items.index();
    let beside = index
        .on_lane(lane)
        .filter_map(|(id, at, _)| {
            let heard = m.items.get(id)?.heard?;
            Some((at.get().abs_diff(start.get()), m.items.get(heard.clip)?.lane))
        })
        .min_by_key(|(far, _)| *far)
        .map(|(_, lane)| lane);
    lanes(m, sequence)
        .into_iter()
        .flat_map(|under| index.overlapping(under, start, Tick::new(end)))
        .filter_map(|(id, from, to)| {
            let clip = m.items.get(id)?;
            let over = to.get().min(end) - from.get().max(start.get());
            if over.checked_mul(2)? < len.get() || !sounds(m, clip) {
                return None;
            }
            let heard = moments(m, id, start, len)?;
            let rank = (
                beside == Some(clip.lane),
                over,
                is_sound_clip(m, clip),
                std::cmp::Reverse(clip.len.get()),
            );
            Some((rank, heard))
        })
        .max_by_key(|(rank, heard)| (*rank, heard.clip))
        .map(|(_, heard)| heard)
}

/// Whether an item is a caption: a title on a caption lane.
fn is_caption(m: &Model, item: &Item) -> bool {
    matches!(item.content, Content::Title(_))
        && m.lanes
            .get(item.lane)
            .is_some_and(|lane| lane.captions.is_some())
}

/// Whether a caption's words were timed, as those heard or read aloud
/// are; one without is the user's own writing.
fn is_timed(caption: &Item) -> bool {
    matches!(&caption.content, Content::Title(title) if !title.words.is_empty())
}

/// The clip's time map, when it cuts a file.
fn map_of(item: &Item) -> Option<&TimeMap> {
    match &item.content {
        Content::Media(cut) => Some(&cut.time),
        _ => None,
    }
}

/// The content tick a clip shows at timeline tick `t`, in or out of its
/// window.
fn content_at(clip: &Item, t: i64) -> f64 {
    clip.offset.get() as f64 + (t as f64 - clip.start.get() as f64)
}

/// The timeline tick at which a clip shows content tick `c`.
fn timeline_at(clip: &Item, c: f64) -> f64 {
    clip.start.get() as f64 + (c - clip.offset.get() as f64)
}

/// A keyed map's keys as (content, source) ticks, first to last.
fn keys(map: &TimeMap) -> Vec<(f64, f64, Option<&TimeCurve>)> {
    match map {
        TimeMap::Keyed { first, rest, .. } => std::iter::once((first, None))
            .chain(rest.iter().map(|(curve, point)| (point, Some(curve))))
            .map(|(point, curve)| (point.at.get() as f64, point.source.get() as f64, curve))
            .collect(),
        TimeMap::Linear { .. } | TimeMap::Unknown(_) => Vec::new(),
    }
}

/// The source tick a map plays at content tick `c`, past a keyed map's
/// keys too, at the pace of its first or last stretch. `None` for a map
/// this build cannot read.
fn source(map: &TimeMap, c: f64) -> Option<f64> {
    match map {
        TimeMap::Linear { src_in, speed } => {
            Some(src_in.get() as f64 + c * f64::from(speed.num()) / f64::from(speed.den()))
        }
        TimeMap::Keyed { .. } => {
            let keys = keys(map);
            let stretch = keys
                .windows(2)
                .position(|pair| c < pair[1].0)
                .unwrap_or(keys.len().saturating_sub(2));
            let ((a0, s0, _), (a1, s1, curve)) = (*keys.get(stretch)?, *keys.get(stretch + 1)?);
            let straight = s0 + (c - a0) * (s1 - s0) / (a1 - a0);
            let inside = c >= a0 && c <= a1;
            match curve {
                Some(TimeCurve::Smooth { .. }) if inside => map
                    .source_of(Tick::new(c.round() as i64))
                    .map(|s| s.get() as f64),
                _ => Some(straight),
            }
        }
        TimeMap::Unknown(_) => None,
    }
}

/// The content tick at which a map plays source tick `s`: the inverse of
/// [`source`], past a keyed map's keys at the pace of its end stretch.
fn content_of(map: &TimeMap, s: f64) -> Option<f64> {
    match map {
        TimeMap::Linear { src_in, speed } => {
            Some((s - src_in.get() as f64) * f64::from(speed.den()) / f64::from(speed.num()))
        }
        TimeMap::Keyed { .. } => {
            let keys = keys(map);
            // The source runs one way all along (rule 28).
            let rising = keys.last()?.1 >= keys.first()?.1;
            let past = |key: f64| if rising { s < key } else { s > key };
            let stretch = keys
                .windows(2)
                .position(|pair| past(pair[1].1))
                .unwrap_or(keys.len().saturating_sub(2));
            let ((a0, s0, _), (a1, s1, curve)) = (*keys.get(stretch)?, *keys.get(stretch + 1)?);
            let straight = a0 + (s - s0) * (a1 - a0) / (s1 - s0);
            let inside = if rising {
                s >= s0 && s <= s1
            } else {
                s <= s0 && s >= s1
            };
            match curve {
                Some(TimeCurve::Smooth { .. }) if inside => {
                    // The curve rises (or falls) all along its stretch:
                    // halve the stretch until it is a tick wide.
                    let (mut low, mut high) = (a0, a1);
                    for _ in 0..64 {
                        if high - low <= 1.0 {
                            break;
                        }
                        let mid = (low + high) / 2.0;
                        let at = source(map, mid)?;
                        if past(at) {
                            high = mid;
                        } else {
                            low = mid;
                        }
                    }
                    Some((low + high) / 2.0)
                }
                _ => Some(straight),
            }
        }
        TimeMap::Unknown(_) => None,
    }
}

/// Where a clip plays a caption's whole content: the timeline ticks of
/// its first and last moment, earlier first.
fn span_on(clip: &Item, heard: &Heard) -> Option<(f64, f64)> {
    let map = map_of(clip)?;
    let a = timeline_at(clip, content_of(map, heard.from.get() as f64)?);
    let b = timeline_at(clip, content_of(map, heard.to.get() as f64)?);
    (a.is_finite() && b.is_finite()).then(|| (a.min(b), a.max(b)))
}

/// Where a caption heard in a clip goes: its start, its window's offset
/// and its length. `None` when the clip, with the pieces it plays on
/// into (see [`reach`]), shows none of it.
fn placed_on(m: &Model, id: ItemId, clip: &Item, heard: &Heard) -> Option<(Tick, Tick, TickLen)> {
    let (low, high) = span_on(clip, heard)?;
    let low = low.round() as i64;
    let high = high.round() as i64;
    let (from, to) = reach(m, id, clip)?;
    let start = low.max(from);
    let end = high.min(to);
    let len = TickLen::new(end.checked_sub(start)?)?;
    Some((Tick::new(start), Tick::new(start - low), len))
}

/// Where a caption hanging from a clip goes: all of it, wherever the
/// clip's window ends, and not before zero.
fn hung_on(clip: &Item, heard: &Heard) -> Option<(Tick, Tick, TickLen)> {
    let (low, high) = span_on(clip, heard)?;
    let len = TickLen::new((high - low).round() as i64)?;
    Some((
        Tick::new((low.round() as i64).max(0)),
        Tick::ZERO,
        len,
    ))
}

/// Whether a caption hangs from its clip: it was put where the clip does
/// not play all of it, and stands there whole.
fn hangs(m: &Model, caption: &Item) -> bool {
    let Some(heard) = &caption.heard else {
        return false;
    };
    let Some(clip) = m.items.get(heard.clip) else {
        return false;
    };
    hung_on(clip, heard).is_some_and(|at| at_home(caption, at))
        && !placed_on(m, heard.clip, clip, heard).is_some_and(|at| at_home(caption, at))
}

/// Whether `after` plays on from `before` without a break: the same file
/// the same way on the same lane, the one starting where the other ends
/// on the timeline and in content time, as a split leaves them.
fn unbroken(before: &Item, after: &Item) -> bool {
    let same = match (&before.content, &after.content) {
        (Content::Media(a), Content::Media(b)) => a.media == b.media && a.time == b.time,
        _ => false,
    };
    same && before.lane == after.lane
        && before.end() == Some(after.start)
        && before.window_end() == Some(after.offset)
}

/// The pieces a clip plays on with unbroken, either side, as a split
/// left them: a caption across the cut stays whole. Each is found on
/// the clip's lane, ending where the next starts.
fn pieces(m: &Model, id: ItemId, clip: &Item) -> Vec<ItemId> {
    let mut out = Vec::new();
    let index = m.items.index();
    let mut at = (id, clip);
    while let Some((before, _, _)) = index
        .overlapping(clip.lane, at.1.start - TickLen::ONE, at.1.start)
        .into_iter()
        .find(|(other, _, _)| m.items.get(*other).is_some_and(|o| unbroken(o, at.1)))
    {
        if out.contains(&before) || before == id || out.len() > 256 {
            break;
        }
        out.push(before);
        at = (before, m.items.get(before).map(|b| &**b).unwrap_or(clip));
    }
    let mut at = (id, clip);
    while let Some(end) = at.1.end()
        && let Some((after, _, _)) = index
            .overlapping(clip.lane, end, end + TickLen::ONE)
            .into_iter()
            .find(|(other, _, _)| m.items.get(*other).is_some_and(|o| unbroken(at.1, o)))
    {
        if out.contains(&after) || after == id || out.len() > 256 {
            break;
        }
        out.push(after);
        at = (after, m.items.get(after).map(|a| &**a).unwrap_or(clip));
    }
    out
}

/// The span of the timeline a clip's captions may show over: its own,
/// and that of the pieces it plays on with unbroken (see [`pieces`]).
fn reach(m: &Model, id: ItemId, clip: &Item) -> Option<(i64, i64)> {
    let (mut from, mut to) = (clip.start.get(), clip.end()?.get());
    for piece in pieces(m, id, clip) {
        if let Some(piece) = m.items.get(piece) {
            from = from.min(piece.start.get());
            to = to.max(piece.end()?.get());
        }
    }
    Some((from, to))
}

/// The source a clip's window shows, low end first.
fn shown(clip: &Item) -> Option<(f64, f64)> {
    let map = map_of(clip)?;
    let a = source(map, clip.offset.get() as f64)?;
    let b = source(map, clip.offset.get() as f64 + clip.len.get() as f64)?;
    Some((a.min(b), a.max(b)))
}

/// A caption's words timed again for a clip played another way: each
/// word's moments found in the source through the clip as it was, and
/// timed from the caption's new start through the clip as it is. Words
/// that would come out of order keep their places, scaled to the new
/// length.
fn retimed(words: &[TimedWord], heard: &Heard, was: &Item, is: &Item) -> Option<Vec<TimedWord>> {
    let (old_low, old_high) = span_on(was, heard)?;
    let (new_low, new_high) = span_on(is, heard)?;
    let (old_map, new_map) = (map_of(was)?, map_of(is)?);
    let tps = TICKS_PER_SECOND as f64;
    let moved = |seconds: f64| -> Option<f64> {
        let t = old_low + seconds * tps;
        let s = source(old_map, content_at(was, t.round() as i64))?;
        let t = timeline_at(is, content_of(new_map, s)?);
        Some(((t - new_low) / tps).max(0.0))
    };
    let mut out = Vec::with_capacity(words.len());
    let mut after = 0.0_f64;
    let mut in_order = true;
    for word in words {
        let (Some(start), Some(end)) = (moved(word.start), moved(word.end)) else {
            in_order = false;
            break;
        };
        let (start, end) = (start.min(end), start.max(end));
        if !start.is_finite() || !end.is_finite() || start < after {
            in_order = false;
            break;
        }
        after = start;
        out.push(TimedWord {
            start,
            end,
            ..*word
        });
    }
    if in_order {
        return Some(out);
    }
    let scale = (new_high - new_low) / (old_high - old_low);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    Some(
        words
            .iter()
            .map(|word| TimedWord {
                start: word.start * scale,
                end: word.end * scale,
                ..*word
            })
            .collect(),
    )
}

/// Whether the clip plays its source somewhere else on the timeline
/// than it did.
fn moved(was: &Item, is: &Item) -> bool {
    was.start != is.start
        || was.len != is.len
        || was.offset != is.offset
        || map_of(was) != map_of(is)
}

/// One caption the pass places again.
struct Plan {
    /// The caption on its lane, or `None` for one a clip kept hidden.
    id: Option<ItemId>,
    /// The caption as it is.
    item: Item,
    /// The clip it is heard in from now on; `None` when its clip went.
    holder: Option<ItemId>,
    /// Whether it hangs from its clip rather than showing with it.
    hung: bool,
}

impl Ed<'_> {
    /// Maps to the sound under it every caption heard in nothing that the
    /// command placed or moved, and every one laid over a sound the
    /// command moved, from where it lay before.
    fn map_unheard(&mut self, base: &Model) -> Result<(), CommandError> {
        let changes = self.d.changes().items;
        let loose = |item: &Item| item.heard.is_none() && is_caption(self.d, item);
        let mut placed: Vec<ItemId> = changes
            .added
            .iter()
            .filter(|(_, item)| loose(item))
            .map(|(id, _)| *id)
            .collect();
        placed.extend(
            changes
                .replaced
                .iter()
                .filter(|r| loose(&r.new) && placed_differently(&r.old, &r.new))
                .map(|r| r.id),
        );
        let mut mapped: Vec<(ItemId, Heard)> = placed
            .iter()
            .filter_map(|id| {
                let item = self.d.items.get(*id)?;
                Some((*id, sound_under(self.d, item.lane, item.start, item.len)?))
            })
            .collect();
        for sound in &changes.replaced {
            if !moved(&sound.old, &sound.new) || !sounds(base, &sound.old) {
                continue;
            }
            let Some((lane, end)) = base.lanes.get(sound.old.lane).zip(sound.old.end()) else {
                continue;
            };
            for over in lanes(base, lane.sequence) {
                if base.lanes.get(over).is_none_or(|l| l.captions.is_none()) {
                    continue;
                }
                for (id, _, _) in base.items.index().overlapping(over, sound.old.start, end) {
                    let (Some(was), Some(is)) = (base.items.get(id), self.d.items.get(id)) else {
                        continue;
                    };
                    if placed.contains(&id) || !loose(is) || placed_differently(was, is) {
                        continue;
                    }
                    if let Some(heard) = sound_under(base, was.lane, was.start, was.len)
                        && heard.clip == sound.id
                    {
                        mapped.push((id, heard));
                    }
                }
            }
        }
        drop(changes);
        for (id, heard) in mapped {
            self.d.items.update(id, |item| item.heard = Some(heard))?;
        }
        Ok(())
    }

    /// The pass: every caption heard in a clip the command moved,
    /// trimmed, split, re-timed or took away, placed again where its clip
    /// now plays its moments; every caption the command placed by hand
    /// heard in nothing. Changes nothing when the command touched no clip
    /// a caption is heard in and no such caption.
    pub(crate) fn follow_heard(&mut self) -> Result<(), CommandError> {
        let base = self.d.base().clone();
        self.map_unheard(&base)?;
        let changes = self.d.changes().items;
        // The clips whose moments moved, and the captions the command
        // touched itself.
        let mut clips: Vec<ItemId> = Vec::new();
        for replaced in &changes.replaced {
            if moved(&replaced.old, &replaced.new) {
                clips.push(replaced.id);
            }
        }
        clips.extend(changes.removed.iter().map(|(id, _)| *id));
        // A piece that played on unbroken from one of them may now show
        // less of a caption across the cut, or more.
        let mut sides: Vec<ItemId> = Vec::new();
        for clip in &clips {
            if let Some(was) = base.items.get(*clip) {
                sides.extend(pieces(&base, *clip, was));
            }
        }
        for side in sides {
            if !clips.contains(&side) && self.d.items.contains(side) {
                clips.push(side);
            }
        }
        // The clips a caption could go to: those the command made, and
        // those whose moments it moved.
        let mut candidates: Vec<ItemId> = changes.added.iter().map(|(id, _)| *id).collect();
        candidates.extend(clips.iter().copied());
        clips.retain(|clip| {
            let was = base.items.get(*clip);
            was.is_some_and(|was| !was.unheard.is_empty())
                || base.items.index().heard_in(*clip).next().is_some()
                || self.d.items.index().heard_in(*clip).next().is_some()
        });
        let touched: Vec<ItemId> = changes
            .added
            .iter()
            .filter(|(_, item)| item.heard.is_some())
            .map(|(id, _)| *id)
            .chain(
                changes
                    .replaced
                    .iter()
                    .filter(|r| {
                        r.new.heard.is_some()
                            && (placed_differently(&r.old, &r.new) || r.old.heard != r.new.heard)
                    })
                    .map(|r| r.id),
            )
            .collect();
        // What a copy took that is its original's.
        let strays: Vec<ItemId> = changes
            .added
            .iter()
            .filter(|(id, item)| {
                item.unheard
                    .iter()
                    .any(|hidden| hidden.heard.map(|h| h.clip) != Some(*id))
            })
            .map(|(id, _)| *id)
            .collect();
        if clips.is_empty() && touched.is_empty() && strays.is_empty() {
            return Ok(());
        }
        drop(changes);
        for id in strays {
            self.d.items.update(id, |item| {
                item.unheard
                    .retain(|hidden| hidden.heard.map(|h| h.clip) == Some(id));
            })?;
        }

        let mut plans: Vec<Plan> = Vec::new();
        let mut planned: BTreeSet<ItemId> = BTreeSet::new();
        // The clips each kept hidden, to be laid again.
        let mut holders: BTreeSet<ItemId> = BTreeSet::new();
        for clip in clips {
            let Some(was) = base.items.get(clip).cloned() else {
                continue;
            };
            let now = self.d.items.get(clip).cloned();
            let reference = now.as_deref().unwrap_or(&was);
            // The clip, and the pieces a split left of it or a merge made
            // of it: clips the command made or changed that play the same
            // file the same way on the same lane.
            let mut family: Vec<ItemId> = Vec::new();
            let stays = now.as_deref().is_some_and(|now| map_of(now).is_some());
            if stays {
                family.push(clip);
            }
            let window_changed = now
                .as_deref()
                .is_none_or(|now| now.len != was.len || now.offset != was.offset);
            if window_changed {
                for id in candidates.iter().filter(|id| **id != clip) {
                    let Some(piece) = self.d.items.get(*id) else {
                        continue;
                    };
                    let same = match (&piece.content, &reference.content) {
                        (Content::Media(a), Content::Media(b)) => {
                            a.media == b.media && a.time == b.time
                        }
                        _ => false,
                    };
                    if same && piece.lane == reference.lane {
                        family.push(*id);
                    }
                }
            }
            let mut captions: Vec<(Option<ItemId>, Item)> = Vec::new();
            let on_lane: BTreeSet<ItemId> = base
                .items
                .index()
                .heard_in(clip)
                .chain(self.d.items.index().heard_in(clip))
                .collect();
            for id in on_lane {
                if let Some(caption) = self.d.items.get(id)
                    && caption.heard.is_some_and(|h| h.clip == clip)
                {
                    captions.push((Some(id), (**caption).clone()));
                }
            }
            captions.extend(reference.unheard.iter().cloned().map(|item| (None, item)));
            if now.is_some() {
                holders.insert(clip);
            }
            for (id, mut caption) in captions {
                let Some(heard) = caption.heard else {
                    continue;
                };
                let hung = id
                    .and_then(|id| base.items.get(id))
                    .is_some_and(|before| {
                        // One mapped only now lies where it did.
                        hangs(&base, if before.heard.is_some() { before } else { &caption })
                    });
                let middle = (heard.from.get() as f64 + heard.to.get() as f64) / 2.0;
                let holder = family
                    .iter()
                    .filter_map(|id| {
                        let piece = self.d.items.get(*id)?;
                        let (low, high) = shown(piece)?;
                        let off = if middle < low {
                            low - middle
                        } else if middle > high {
                            middle - high
                        } else {
                            0.0
                        };
                        Some((off, *id))
                    })
                    // With the clip gone, only a piece that plays the
                    // caption's middle takes it.
                    .filter(|(off, _)| stays || *off == 0.0)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, id)| id);
                if let Some(holder) = holder
                    && let Some(is) = self.d.items.get(holder)
                    && map_of(&was) != map_of(is)
                    && let Content::Title(title) = &mut caption.content
                    && let Some(words) = retimed(&title.words, &heard, &was, is)
                {
                    title.words = words;
                }
                if let Some(holder) = holder {
                    holders.insert(holder);
                    caption.heard = Some(Heard {
                        clip: holder,
                        ..heard
                    });
                }
                if let Some(id) = id {
                    planned.insert(id);
                    // Moved or trimmed by the command itself, and not
                    // with its clip: placed by hand.
                    let by_hand = base
                        .items
                        .get(id)
                        .is_none_or(|before| placed_differently(before, &caption))
                        && !holder
                            .and_then(|holder| self.d.items.get(holder))
                            .and_then(|clip| {
                                if hung {
                                    hung_on(clip, caption.heard.as_ref()?)
                                } else {
                                    placed_on(self.d, holder?, clip, caption.heard.as_ref()?)
                                }
                            })
                            .is_some_and(|at| at_home(&caption, at));
                    if by_hand {
                        self.anchor(id)?;
                        continue;
                    }
                }
                plans.push(Plan {
                    id,
                    item: caption,
                    holder,
                    hung,
                });
            }
        }

        // The captions the command placed by hand.
        for id in touched {
            if planned.contains(&id) {
                continue;
            }
            let Some(caption) = self.d.items.get(id).cloned() else {
                continue;
            };
            let Some(heard) = caption.heard else {
                continue;
            };
            let where_heard = self
                .d
                .items
                .get(heard.clip)
                .and_then(|clip| placed_on(self.d, heard.clip, clip, &heard));
            if !where_heard.is_some_and(|at| at_home(&caption, at)) {
                self.anchor(id)?;
            }
        }

        if plans.is_empty() {
            return Ok(());
        }
        self.lay(plans, holders)
    }

    /// A caption placed by hand, heard from now on in the same clip at the
    /// moments it now sits over, in its window or past it, so it keeps
    /// following the clip from where it was put. One cut at its start is
    /// what is left of it from here on, its words timed from its new start.
    fn anchor(&mut self, id: ItemId) -> Result<(), CommandError> {
        let Some(caption) = self.d.items.get(id).cloned() else {
            return Ok(());
        };
        let sequence = |lane: LaneId| self.d.lanes.get(lane).map(|lane| lane.sequence);
        let anchored = caption.heard.and_then(|heard| {
            let clip = self.d.items.get(heard.clip)?;
            if sequence(clip.lane)? != sequence(caption.lane)? {
                return None;
            }
            moments(self.d, heard.clip, caption.start, caption.len)
        });
        let cut = (caption.offset - Tick::ZERO).get() as f64 / TICKS_PER_SECOND as f64;
        self.d.items.update(id, |caption| {
            caption.heard = anchored;
            if anchored.is_some() && cut != 0.0 {
                caption.offset = Tick::ZERO;
                if let Content::Title(title) = &mut caption.content {
                    for word in &mut title.words {
                        word.start = (word.start - cut).max(0.0);
                        word.end = (word.end - cut).max(word.start);
                    }
                }
            }
        })?;
        Ok(())
    }

    /// Lays the planned captions: each on its lane where its clip plays
    /// it, where nothing else is; the rest hidden in their clips; those
    /// whose clip went, gone.
    fn lay(&mut self, plans: Vec<Plan>, holders: BTreeSet<ItemId>) -> Result<(), CommandError> {
        let moving: Vec<ItemId> = plans.iter().filter_map(|plan| plan.id).collect();
        let mut hidden: BTreeMap<ItemId, Vec<Item>> =
            holders.iter().map(|id| (*id, Vec::new())).collect();
        let mut laid: Vec<(LaneId, i64, i64)> = Vec::new();
        let mut places: Vec<_> = plans
            .into_iter()
            .map(|plan| {
                let at = plan.holder.and_then(|holder| {
                    let clip = self.d.items.get(holder)?;
                    let heard = plan.item.heard.as_ref()?;
                    if plan.hung {
                        hung_on(clip, heard)
                    } else {
                        placed_on(self.d, holder, clip, heard)
                    }
                });
                (plan, at)
            })
            .collect();
        places.sort_by_key(|(_, at)| at.map(|(start, _, _)| start));
        let mut puts: Vec<(Option<ItemId>, Item)> = Vec::new();
        for (plan, at) in places {
            let Plan {
                id, item, holder, ..
            } = plan;
            let Some(holder) = holder else {
                // Its clip went: so does it, unless the user wrote it.
                if let Some(id) = id {
                    if is_timed(&item) {
                        self.d.items.remove(id)?;
                    } else {
                        self.d.items.update(id, |caption| caption.heard = None)?;
                    }
                }
                continue;
            };
            let free = at.filter(|(start, _, len)| {
                let (from, to) = (start.get(), start.get() + len.get());
                self.d.lanes.contains(item.lane)
                    && is_free(self.d, item.lane, *start, *len, &moving)
                    && laid
                        .iter()
                        .all(|(lane, a, b)| *lane != item.lane || to <= *a || from >= *b)
            });
            match free {
                Some((start, offset, len)) => {
                    laid.push((item.lane, start.get(), start.get() + len.get()));
                    let mut item = item;
                    item.start = start;
                    item.offset = offset;
                    item.len = len;
                    puts.push((id, item));
                }
                None => {
                    if let Some(id) = id {
                        self.d.items.remove(id)?;
                    }
                    hidden.entry(holder).or_default().push(item);
                }
            }
        }
        for (id, item) in puts {
            match id {
                Some(id) => {
                    if self.d.items.get(id).is_some_and(|now| **now != item) {
                        self.d.items.replace(id, item)?;
                    }
                }
                None => {
                    let copy = self.copy_of(&item)?;
                    let item = Item {
                        heard: item.heard,
                        ..copy
                    };
                    self.insert_item(item)?;
                }
            }
        }
        for (holder, mut list) in hidden {
            list.sort_by_key(|item| item.start);
            if self
                .d
                .items
                .get(holder)
                .is_some_and(|clip| clip.unheard != list)
            {
                self.d.items.update(holder, |clip| clip.unheard = list)?;
            }
        }
        Ok(())
    }
}

/// Whether two ticks are within [`NEAR`] of each other.
fn near(a: i64, b: i64) -> bool {
    a.abs_diff(b) <= NEAR as u64
}

/// Whether a caption is where its clip plays it.
fn at_home(caption: &Item, (start, offset, len): (Tick, Tick, TickLen)) -> bool {
    near(start.get(), caption.start.get())
        && near(offset.get(), caption.offset.get())
        && near(len.get(), caption.len.get())
}

/// Whether an edit moved or trimmed a caption.
fn placed_differently(was: &Item, is: &Item) -> bool {
    was.start != is.start || was.len != is.len || was.offset != is.offset
}
