// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Each kind of thing in its place: captions over pictures over sound,
//! whichever way it is placed or dragged.

use meatika_doc::commands::{Applied, ClipMove, Command, Cue, LaneRole, lane_role, run};
use meatika_doc::model::{CaptionLook, ItemId, LaneId, Media, MediaId, MediaKind, Model, Size};
use meatika_doc::{Budget, Document, Entry, History, Origin, TICKS_PER_SECOND, Tick, TickLen, TypedId};

type Hist = History<Model, Command, ()>;

fn at(s: i64) -> Tick {
    Tick::new(s * TICKS_PER_SECOND)
}

fn exec(h: &mut Hist, command: Command) -> Applied {
    let outcome =
        run(h.current(), &command, Origin(0)).unwrap_or_else(|e| panic!("refused: {e}"));
    if let Some(commit) = outcome.commit {
        h.record(commit, Entry::new(vec![command], (), ())).unwrap();
    }
    outcome.applied
}

fn created<I: TypedId>(applied: &Applied) -> I {
    applied.created.unwrap().typed().unwrap()
}

/// A timeline, with ten seconds of video and of sound in the bin.
fn project() -> (Hist, MediaId, MediaId) {
    let mut h = History::new(Document::new(), Budget::default());
    exec(&mut h, Command::AddTimeline);
    let mut add = |name: &str, kind| {
        created(&exec(
            &mut h,
            Command::AddMedia {
                media: Media {
                    path: name.into(),
                    name: name.into(),
                    kind,
                    length: TickLen::new(10 * TICKS_PER_SECOND),
                    size: Size::new(1920, 1080),
                    has_sound: true,
                    ..Media::default()
                },
            },
        ))
    };
    let video = add("talk.mp4", MediaKind::Video);
    let sound = add("voice.wav", MediaKind::Audio);
    (h, video, sound)
}

fn place(h: &mut Hist, media: MediaId, start: i64) -> ItemId {
    created(&exec(
        h,
        Command::AddClipAtFirstFree {
            media,
            start: at(start),
        },
    ))
}

fn captioned(h: &mut Hist, start: i64, clip: Option<ItemId>) -> LaneId {
    created(&exec(
        h,
        Command::PlaceCaptions {
            cues: vec![Cue {
                start: at(start),
                len: TickLen::new(TICKS_PER_SECOND).unwrap(),
                words: "a caption".into(),
                times: Vec::new(),
                heard: clip,
            }],
            look: CaptionLook::default(),
            lane: None,
        },
    ))
}

/// The lanes with something on them, top first.
fn stack(h: &Hist) -> Vec<LaneRole> {
    let m = h.current().tables();
    let sequence = m.view.showing.unwrap();
    let mut roles: Vec<LaneRole> = m
        .lanes
        .index()
        .of(sequence)
        .map(|(id, _)| lane_role(m, id))
        .filter(|role| *role != LaneRole::Empty)
        .collect();
    roles.reverse();
    roles
}

fn lane_of(h: &Hist, id: ItemId) -> LaneId {
    h.current().tables().items.get(id).unwrap().lane
}

#[test]
fn captions_sit_over_pictures_over_sounds_in_any_order() {
    use LaneRole::{Captions, Picture, Sound};
    for order in ["vsc", "svc", "csv", "cvs", "scv", "vcs"] {
        let (mut h, video, sound) = project();
        for step in order.chars() {
            match step {
                'v' => drop(place(&mut h, video, 0)),
                's' => drop(place(&mut h, sound, 0)),
                _ => drop(captioned(&mut h, 0, None)),
            }
        }
        assert_eq!(stack(&h), [Captions, Picture, Sound], "{order}");
        // Another of each, over the same moment.
        place(&mut h, sound, 0);
        place(&mut h, video, 0);
        assert_eq!(
            stack(&h),
            [Captions, Picture, Picture, Sound, Sound],
            "{order}"
        );
    }
}

#[test]
fn a_clip_dropped_on_the_wrong_lane_goes_to_its_own_kind() {
    let (mut h, video, sound) = project();
    let picture = place(&mut h, video, 0);
    let heard = place(&mut h, sound, 0);
    let captions = captioned(&mut h, 0, None);
    for (media, lane) in [
        (sound, lane_of(&h, picture)),
        (sound, captions),
        (video, lane_of(&h, heard)),
        (video, captions),
    ] {
        let made: ItemId = created(&exec(
            &mut h,
            Command::AddClip {
                media,
                lane,
                start: at(20),
                ripple: true,
            },
        ));
        let home = if media == sound { heard } else { picture };
        assert_eq!(lane_of(&h, made), lane_of(&h, home));
        h.undo().unwrap();
    }
}

#[test]
fn a_drag_keeps_each_kind_among_its_own() {
    let (mut h, video, sound) = project();
    let picture = place(&mut h, video, 0);
    let heard = place(&mut h, sound, 0);
    let captions = captioned(&mut h, 0, Some(heard));
    let caption = {
        let m = h.current().tables();
        m.items.index().on_lane(captions).next().unwrap().0
    };
    for id in [picture, heard, caption] {
        for lane in [lane_of(&h, picture), lane_of(&h, heard), captions] {
            let home = lane_of(&h, id);
            exec(
                &mut h,
                Command::MoveClips {
                    moves: vec![ClipMove {
                        item: id,
                        start: at(3),
                        lane: Some(lane),
                    }],
                },
            );
            assert_eq!(lane_of(&h, id), home);
        }
    }
}

#[test]
fn captions_of_a_second_clip_share_the_lane_and_a_second_set_does_not() {
    let (mut h, _, sound) = project();
    let first = place(&mut h, sound, 0);
    let second = place(&mut h, sound, 20);
    let lane = captioned(&mut h, 0, Some(first));
    assert_eq!(captioned(&mut h, 21, Some(second)), lane);
    assert_ne!(captioned(&mut h, 0, Some(first)), lane);
}
