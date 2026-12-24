// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where things go: free lanes, gaps, new lanes, and moving what follows
//! along a lane.

use std::collections::BTreeSet;

use crate::model::{
    Content, Item, ItemId, Lane, LaneId, MediaKind, Model, OrderKey, SequenceId, Take,
};
use crate::time::{Tick, TickDur, TickLen};

use super::{CommandError, Ed};

/// Where a new lane goes in its sequence's stack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stack {
    /// Above every other.
    Top,
    /// Under every other.
    Bottom,
    /// Just above this one.
    Above(LaneId),
}

/// What a lane is for, which what is on it says: captions over pictures
/// over sound, so each kind of thing is always found in one place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LaneRole {
    /// A caption lane.
    Captions,
    /// A lane with a picture, a title, a figure or a layer on it.
    Picture,
    /// A lane with nothing on it but sound.
    Sound,
    /// A lane with nothing on it, which takes either.
    Empty,
}

/// Whether an item is a clip that is only heard: a sound file, or a
/// video's sound detached from it.
pub fn is_sound_clip(m: &Model, item: &Item) -> bool {
    match &item.content {
        Content::Media(cut) => {
            cut.take == Take::Sound
                || m.media
                    .get(cut.media)
                    .is_some_and(|media| media.kind == MediaKind::Audio)
        }
        _ => false,
    }
}

/// What a lane is for, but for `except`.
fn role_but(m: &Model, lane: LaneId, except: &[ItemId]) -> LaneRole {
    if m.lanes.get(lane).is_some_and(|l| l.captions.is_some()) {
        return LaneRole::Captions;
    }
    let mut role = LaneRole::Empty;
    let mut layered = false;
    for (id, _, _) in m.items.index().on_lane(lane) {
        if except.contains(&id) {
            continue;
        }
        match m.items.get(id) {
            Some(item) if is_sound_clip(m, item) => role = LaneRole::Sound,
            // A layer over sound sits among sounds or pictures alike.
            Some(item) if matches!(item.content, Content::SoundLayer) => layered = true,
            _ => return LaneRole::Picture,
        }
    }
    if role == LaneRole::Empty && layered {
        return LaneRole::Picture;
    }
    role
}

/// What a lane is for.
pub fn lane_role(m: &Model, lane: LaneId) -> LaneRole {
    role_but(m, lane, &[])
}

/// What an item needs its lane to be: a caption stays among captions,
/// a sound among sounds, and all else among pictures.
fn role_of(m: &Model, item: &Item) -> LaneRole {
    let captions = m
        .lanes
        .get(item.lane)
        .is_some_and(|lane| lane.captions.is_some());
    if captions && matches!(item.content, Content::Title(_)) {
        LaneRole::Captions
    } else if is_sound_clip(m, item) {
        LaneRole::Sound
    } else {
        LaneRole::Picture
    }
}

/// Whether a lane takes something of `role`. An empty lane takes a sound
/// only under every picture, and a picture only over every sound. The
/// lowest lane is kept for sound while a picture is over it, and the
/// highest for pictures while a sound is under it.
fn takes(m: &Model, lane: LaneId, role: LaneRole, except: &[ItemId]) -> bool {
    let on = role_but(m, lane, except);
    if on != LaneRole::Empty {
        return on == role;
    }
    let Some(sequence) = m.lanes.get(lane).map(|lane| lane.sequence) else {
        return false;
    };
    let all = lanes(m, sequence);
    let at = all.iter().position(|l| *l == lane).unwrap_or(0);
    let has = |lanes: &[LaneId], role| lanes.iter().any(|l| role_but(m, *l, except) == role);
    match role {
        LaneRole::Sound => {
            let over = |l: &LaneId| {
                matches!(role_but(m, *l, except), LaneRole::Picture | LaneRole::Empty)
            };
            let last = !all[at + 1..].iter().any(over);
            let below = &all[..at];
            let kept = last && has(below, LaneRole::Sound);
            !kept && !has(below, LaneRole::Picture)
        }
        LaneRole::Picture => {
            let kept = at == 0 && has(&all[1..], LaneRole::Picture);
            !has(&all[at + 1..], LaneRole::Sound) && !kept
        }
        LaneRole::Captions | LaneRole::Empty => false,
    }
}

/// The lane an item dragged over `wanted` lands on: `wanted` when it is a
/// lane for such an item, and the lane the item is on when it is not.
pub fn landing_lane(m: &Model, id: ItemId, wanted: LaneId) -> LaneId {
    let Some(item) = m.items.get(id) else {
        return wanted;
    };
    let sound_layer = matches!(item.content, Content::SoundLayer);
    let fits = takes(m, wanted, role_of(m, item), &[id])
        || (sound_layer && role_but(m, wanted, &[id]) == LaneRole::Sound);
    if wanted == item.lane || fits {
        wanted
    } else {
        item.lane
    }
}

/// The highest of a sequence's lanes kept for sound: the run from the foot
/// up of lanes of sounds and empty ones, while a picture is over them. A
/// picture's new lane at the foot of the pictures goes just above it.
pub(crate) fn sound_foot(m: &Model, sequence: SequenceId) -> Option<LaneId> {
    let all = lanes(m, sequence);
    let over = all
        .iter()
        .position(|lane| !matches!(lane_role(m, *lane), LaneRole::Sound | LaneRole::Empty))?;
    all[..over].last().copied()
}

/// The lane something dropped over `wanted` lands on: `wanted` when it is
/// a lane for it, else the first of its own kind free over the span; none
/// when a lane will be made for it. `sound` is a clip only heard.
pub fn drop_lane(
    m: &Model,
    wanted: LaneId,
    sound: bool,
    start: Tick,
    len: TickLen,
) -> Option<LaneId> {
    let role = if sound {
        LaneRole::Sound
    } else {
        LaneRole::Picture
    };
    if takes(m, wanted, role, &[]) {
        return Some(wanted);
    }
    free_lane(m, m.lanes.get(wanted)?.sequence, role, start, len)
}

/// The first lane for `role` free over a span: pictures are looked for
/// from the bottom up, sounds from the top down, and a lane already
/// holding such things before an empty one.
fn free_lane(
    m: &Model,
    sequence: SequenceId,
    role: LaneRole,
    start: Tick,
    len: TickLen,
) -> Option<LaneId> {
    let all = lanes(m, sequence);
    let fits = |lane: &LaneId| takes(m, *lane, role, &[]) && is_free(m, *lane, start, len, &[]);
    if role == LaneRole::Sound {
        all.iter()
            .rev()
            .copied()
            .find(|lane| role_but(m, *lane, &[]) == role && fits(lane))
            .or_else(|| all.iter().copied().find(fits))
    } else {
        all.iter().copied().find(fits)
    }
}

/// A sequence's lanes, bottom first.
pub(crate) fn lanes(m: &Model, sequence: SequenceId) -> Vec<LaneId> {
    m.lanes.index().of(sequence).map(|(id, _)| id).collect()
}

/// The main lane of a sequence's: the lowest with a picture on it, as
/// sound sits under it; the lowest of all when none has one.
fn main_lane(m: &Model, all: &[LaneId]) -> Option<LaneId> {
    all.iter()
        .copied()
        .find(|lane| lane_role(m, *lane) == LaneRole::Picture)
        .or_else(|| all.first().copied())
}

/// Whether nothing but `except` is on a lane over `[start, start + len)`.
pub(crate) fn is_free(
    m: &Model,
    lane: LaneId,
    start: Tick,
    len: TickLen,
    except: &[ItemId],
) -> bool {
    let end = start + len;
    m.items
        .index()
        .overlapping(lane, start, end)
        .iter()
        .all(|(id, _, _)| except.contains(id))
}

/// The first place at or after `from` where `len` fits on a lane.
pub(crate) fn gap_from(
    m: &Model,
    lane: LaneId,
    from: Tick,
    len: TickLen,
    except: &[ItemId],
) -> Tick {
    let mut at = from;
    loop {
        let end = at + len;
        let blocking = m
            .items
            .index()
            .overlapping(lane, at, end)
            .into_iter()
            .filter(|(id, _, _)| !except.contains(id))
            .map(|(_, _, end)| end)
            .max();
        match blocking {
            Some(end) => at = end,
            None => return at,
        }
    }
}

/// The nearest place to `want` where `len` fits on a lane, not before
/// zero: the first gap after, or the last before, whichever is nearer.
pub(crate) fn nearest_gap(
    m: &Model,
    lane: LaneId,
    want: Tick,
    len: TickLen,
    except: &[ItemId],
) -> Tick {
    let after = gap_from(m, lane, want, len, except);
    // Walk back over what is in the way.
    let mut at = want;
    let mut before = None;
    for _ in 0..10_000 {
        if at < Tick::ZERO {
            break;
        }
        let blocking = m
            .items
            .index()
            .overlapping(lane, at, at + len)
            .into_iter()
            .filter(|(id, _, _)| !except.contains(id))
            .map(|(_, start, _)| start)
            .min();
        match blocking {
            None => {
                before = Some(at);
                break;
            }
            Some(start) => match start.checked_sub(len) {
                Some(next) if next < at => at = next,
                _ => break,
            },
        }
    }
    match before {
        Some(before) if want - before < after - want => before,
        _ => after,
    }
}

impl Ed<'_> {
    /// A new lane in a sequence's stack.
    pub(crate) fn new_lane(
        &mut self,
        sequence: SequenceId,
        at: Stack,
    ) -> Result<LaneId, CommandError> {
        let order = self.order_at(sequence, at, None);
        let id: LaneId = self.mint()?;
        self.d.lanes.insert(id, Lane::new(sequence, order))?;
        Ok(id)
    }

    /// The order key of a place in a sequence's stack, counted without
    /// the lane that is moving there.
    fn order_at(&self, sequence: SequenceId, at: Stack, moving: Option<LaneId>) -> OrderKey {
        let keys: Vec<(LaneId, OrderKey)> = self
            .d
            .lanes
            .index()
            .of(sequence)
            .filter(|(id, _)| Some(*id) != moving)
            .map(|(id, key)| (id, key.clone()))
            .collect();
        let order = match at {
            Stack::Top => OrderKey::between(keys.last().map(|(_, k)| k), None),
            Stack::Bottom => OrderKey::between(None, keys.first().map(|(_, k)| k)),
            Stack::Above(lane) => {
                let here = keys.iter().position(|(id, _)| *id == lane);
                match here {
                    Some(here) => {
                        OrderKey::between(Some(&keys[here].1), keys.get(here + 1).map(|(_, k)| k))
                    }
                    None => OrderKey::between(keys.last().map(|(_, k)| k), None),
                }
            }
        };
        order.unwrap_or_else(OrderKey::middle)
    }

    /// A lane made for something of `role`: a sound's under every other,
    /// a picture's over the pictures and under the captions, a caption's
    /// on top. An empty lane nobody has hidden or silenced is moved there
    /// rather than a new one made, but for the lowest and the last one over
    /// it, which stay the sound's and the picture's.
    pub(crate) fn lane_made_for(
        &mut self,
        sequence: SequenceId,
        role: LaneRole,
    ) -> Result<LaneId, CommandError> {
        let all = lanes(self.d, sequence);
        let kept = if role == LaneRole::Picture { 1 } else { 2 };
        let spare = all.iter().skip(kept).rev().copied().find(|lane| {
            role_but(self.d, *lane, &[]) == LaneRole::Empty
                && self
                    .d
                    .lanes
                    .get(*lane)
                    .is_some_and(|l| l.visible && !l.muted)
        });
        let at = match role {
            LaneRole::Sound => Stack::Bottom,
            LaneRole::Captions => Stack::Top,
            LaneRole::Picture | LaneRole::Empty => self.under_captions(sequence),
        };
        let Some(spare) = spare else {
            return self.new_lane(sequence, at);
        };
        if at != Stack::Above(spare) {
            let order = self.order_at(sequence, at, Some(spare));
            self.d.lanes.update(spare, |lane| lane.order = order)?;
        }
        Ok(spare)
    }

    /// Whether a lane takes something of `role`.
    pub(crate) fn lane_takes(&self, lane: LaneId, role: LaneRole) -> bool {
        takes(self.d, lane, role, &[])
    }

    /// The top of a sequence's stack, but for the captions over it.
    pub(crate) fn under_captions(&self, sequence: SequenceId) -> Stack {
        let highest = lanes(self.d, sequence)
            .into_iter()
            .rev()
            .find(|lane| role_but(self.d, *lane, &[]) != LaneRole::Captions);
        match highest {
            Some(lane) => Stack::Above(lane),
            None => Stack::Bottom,
        }
    }

    /// The lowest picture lane free over a span, or one made for it.
    pub(crate) fn first_free(
        &mut self,
        sequence: SequenceId,
        start: Tick,
        len: TickLen,
    ) -> Result<LaneId, CommandError> {
        self.free_for(sequence, LaneRole::Picture, start, len)
    }

    /// The first lane for `role` free over a span, or one made for it.
    pub(crate) fn free_for(
        &mut self,
        sequence: SequenceId,
        role: LaneRole,
        start: Tick,
        len: TickLen,
    ) -> Result<LaneId, CommandError> {
        let free = free_lane(self.d, sequence, role, start, len);
        match free {
            Some(lane) => Ok(lane),
            None => self.lane_made_for(sequence, role),
        }
    }

    /// The first lane free over a span above the highest one with
    /// something in it there, or a new one on top.
    pub(crate) fn first_free_above(
        &mut self,
        sequence: SequenceId,
        start: Tick,
        len: TickLen,
    ) -> Result<LaneId, CommandError> {
        let all: Vec<LaneId> = lanes(self.d, sequence)
            .into_iter()
            .filter(|lane| role_but(self.d, *lane, &[]) != LaneRole::Captions)
            .collect();
        let highest = all
            .iter()
            .rposition(|lane| !is_free(self.d, *lane, start, len, &[]));
        let from = highest.map_or(0, |at| at + 1);
        let free = all[from..]
            .iter()
            .copied()
            .find(|lane| takes(self.d, *lane, LaneRole::Picture, &[]));
        match free {
            Some(lane) => Ok(lane),
            None => self.lane_made_for(sequence, LaneRole::Picture),
        }
    }

    /// The picture lane above `lane` (it included) free over a span, or
    /// one made for it.
    pub(crate) fn free_from(
        &mut self,
        lane: LaneId,
        start: Tick,
        len: TickLen,
        except: &[ItemId],
    ) -> Result<LaneId, CommandError> {
        let sequence = self.sequence_of(lane)?;
        let all = lanes(self.d, sequence);
        let from = all.iter().position(|l| *l == lane).unwrap_or(0);
        let free = all[from..]
            .iter()
            .find(|l| {
                let role = role_but(self.d, **l, except);
                (**l == lane || matches!(role, LaneRole::Picture | LaneRole::Empty))
                    && is_free(self.d, **l, start, len, except)
            })
            .copied();
        match free {
            Some(lane) => Ok(lane),
            None => self.lane_made_for(sequence, LaneRole::Picture),
        }
    }

    /// A lane named for a placement: it, if free over the span; a new
    /// lane just above it if not. With none named, the lowest free, or
    /// with `above` the first free above everything there.
    pub(crate) fn lane_for(
        &mut self,
        lane: Option<LaneId>,
        above: bool,
        start: Tick,
        len: TickLen,
    ) -> Result<LaneId, CommandError> {
        // Captions and sounds have their lanes to themselves: a title or a
        // figure dropped on one goes over the pictures instead.
        let elsewhere = lane.is_some_and(|lane| {
            matches!(
                lane_role(self.d, lane),
                LaneRole::Captions | LaneRole::Sound
            )
        });
        match lane.filter(|_| !elsewhere) {
            Some(lane) => {
                let sequence = self.sequence_of(lane)?;
                if is_free(self.d, lane, start, len, &[]) {
                    Ok(lane)
                } else {
                    self.new_lane(sequence, Stack::Above(lane))
                }
            }
            None => {
                let sequence = self.showing()?;
                if above || elsewhere {
                    self.first_free_above(sequence, start, len)
                } else {
                    self.first_free(sequence, start, len)
                }
            }
        }
    }

    /// Puts a new item in, under a new id.
    pub(crate) fn insert_item(&mut self, item: Item) -> Result<ItemId, CommandError> {
        let id: ItemId = self.mint()?;
        self.d.items.insert(id, item)?;
        Ok(id)
    }

    /// Moves every item on a lane that starts at or after `at`, but those
    /// in `except`, by `by`. A move left stops where the first of them
    /// meets what stays, or zero. With `linked`, and the lane the main
    /// lane of a sequence whose linkage is on, every other lane of the
    /// sequence moves the same way, each as far as it can.
    pub(crate) fn ripple(
        &mut self,
        lane: LaneId,
        at: Tick,
        by: TickDur,
        linked: bool,
        except: &[ItemId],
    ) -> Result<(), CommandError> {
        if by == TickDur::ZERO {
            return Ok(());
        }
        let sequence = self.sequence_of(lane)?;
        let mut moving = vec![lane];
        let all = lanes(self.d, sequence);
        let linkage = self.d.sequences.get(sequence).is_some_and(|s| s.linkage);
        if linked && linkage && main_lane(self.d, &all) == Some(lane) {
            moving.extend(all.iter().copied().filter(|l| *l != lane));
        }
        for lane in moving {
            self.shift_lane(lane, at, by, except)?;
        }
        Ok(())
    }

    fn shift_lane(
        &mut self,
        lane: LaneId,
        at: Tick,
        by: TickDur,
        except: &[ItemId],
    ) -> Result<(), CommandError> {
        let on: Vec<(ItemId, Tick, Tick)> = self.d.items.index().on_lane(lane).collect();
        let movers: Vec<(ItemId, Tick)> = on
            .iter()
            .filter(|(id, start, _)| *start >= at && !except.contains(id))
            .map(|(id, start, _)| (*id, *start))
            .collect();
        let Some(first) = movers.iter().map(|(_, s)| *s).min() else {
            return Ok(());
        };
        let mut by = by;
        if by < TickDur::ZERO {
            let movers: BTreeSet<ItemId> = movers.iter().map(|(id, _)| *id).collect();
            let floor = on
                .iter()
                .filter(|(id, start, _)| {
                    !movers.contains(id) && *start < first && !except.contains(id)
                })
                .map(|(_, _, end)| *end)
                .max()
                .unwrap_or(Tick::ZERO)
                .max(Tick::ZERO);
            let room = first - floor;
            if room < TickDur::ZERO {
                return Ok(());
            }
            if -by > room {
                by = -room;
            }
        }
        if by == TickDur::ZERO {
            return Ok(());
        }
        for (id, start) in movers {
            self.update(id, |item| item.start = start + by)?;
        }
        Ok(())
    }

    /// Takes away the transitions of a sequence left over nothing.
    pub(crate) fn sweep_transitions(&mut self, sequence: SequenceId) -> Result<(), CommandError> {
        let all = lanes(self.d, sequence);
        let mut gone = Vec::new();
        for (at, lane) in all.iter().enumerate() {
            for (id, start, end) in self.d.items.index().transitions_on(*lane) {
                let beneath = all[..at].iter().any(|below| {
                    self.d
                        .items
                        .index()
                        .overlapping(*below, start, end)
                        .iter()
                        .any(|(other, _, _)| {
                            self.d.items.get(*other).is_some_and(|i| !i.is_transition())
                        })
                });
                if !beneath {
                    gone.push(id);
                }
            }
        }
        for id in gone {
            self.take_out(id)?;
        }
        Ok(())
    }

    /// Takes an item out, untying what was tied to it.
    pub(crate) fn take_out(&mut self, id: ItemId) -> Result<(), CommandError> {
        if !self.d.items.contains(id) {
            return Ok(());
        }
        let tied: Vec<ItemId> = self.d.items.index().tied_to(id).collect();
        for other in tied {
            self.update(other, |item| item.link = None)?;
        }
        self.d.items.remove(id)?;
        Ok(())
    }

    /// The sequences the items of a list are in.
    pub(crate) fn sequences_of(&self, items: &[ItemId]) -> BTreeSet<SequenceId> {
        items
            .iter()
            .filter_map(|id| self.d.items.get(*id))
            .filter_map(|item| self.d.lanes.get(item.lane).map(|lane| lane.sequence))
            .collect()
    }
}
