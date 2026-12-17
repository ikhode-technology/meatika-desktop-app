// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The Text page's Motion graphics shelf: the catalogue in
//! `meatika_host::graphics`, drawn as cards the shelf plays in.

use meatika_doc::model::{Color as DocColor, ShapeKind};
use meatika_host::graphics::{self, Body, GROUPS, Template};
use slint::{Color, ModelRc, SharedString, VecModel};

use crate::i18n::t;
use crate::ui::{GraphicCardData, GraphicPartView};

fn color(c: DocColor) -> Color {
    Color::from_argb_u8(c.a, c.r, c.g, c.b)
}

/// Which way a move arrives from, as the card draws it.
fn arriving(name: Option<&str>) -> i32 {
    match name {
        Some("slide-right") => 1,
        Some("slide-left") => 2,
        Some("slide-up" | "rise") => 3,
        Some("slide-down" | "drop") => 4,
        _ => 0,
    }
}

fn card(template: &Template) -> GraphicCardData {
    // The card plays a template's parts in over one span: delays scaled
    // to it, the latest part arriving by its end.
    let last = template
        .parts
        .iter()
        .map(|part| part.delay + part.enter.map_or(0.3, |(_, len)| len))
        .fold(0.6_f64, f64::max);
    let parts: Vec<GraphicPartView> = template
        .parts
        .iter()
        .map(|part| {
            let mut view = GraphicPartView {
                x: part.x as f32,
                y: part.y as f32,
                delay: (part.delay / last) as f32,
                len: (part.enter.map_or(0.3, |(_, len)| len) / last) as f32,
                from: arriving(part.enter.map(|(name, _)| name)),
                rotation: part.rotation as f32,
                ..Default::default()
            };
            match &part.body {
                Body::Text {
                    text,
                    font,
                    size,
                    weight,
                    color: fill,
                    stroke,
                    plate,
                    ..
                } => {
                    view.kind = 2;
                    view.text = SharedString::from(*text);
                    view.font = SharedString::from(*font);
                    view.size = *size as f32;
                    view.weight = *weight as i32;
                    view.fill = color(*fill);
                    if let Some((c, width)) = stroke {
                        view.stroke = color(*c);
                        view.stroke_w = *width as f32;
                    }
                    if let Some(c) = plate {
                        view.plate = color(*c);
                        view.plated = true;
                    }
                }
                Body::Shape {
                    kind,
                    width,
                    height,
                    round,
                    fill,
                    to,
                    stroke,
                } => {
                    view.w = *width as f32;
                    view.h = *height as f32;
                    view.radius = *round as f32;
                    view.filled = fill.is_some();
                    view.fill = fill.map_or(Color::from_argb_u8(0, 0, 0, 0), color);
                    if let Some((c, _)) = to {
                        view.fill_to = color(*c);
                        view.blended = true;
                    }
                    if let Some((c, width)) = stroke {
                        view.stroke = color(*c);
                        view.stroke_w = *width as f32;
                    }
                    let glyph = match kind {
                        ShapeKind::Square | ShapeKind::Line => None,
                        ShapeKind::Circle => {
                            view.kind = 1;
                            None
                        }
                        ShapeKind::Heart => Some("♥"),
                        ShapeKind::Star => Some("★"),
                        ShapeKind::Arrow => Some("➜"),
                        ShapeKind::Triangle => Some("▲"),
                        _ => Some("■"),
                    };
                    if let Some(glyph) = glyph {
                        view.kind = 3;
                        view.text = glyph.into();
                        view.fill = fill.or(stroke.map(|(c, _)| c)).map_or(Color::from_rgb_u8(255, 255, 255), color);
                    }
                }
            }
            view
        })
        .collect();
    GraphicCardData {
        id: template.id.into(),
        name: template.name.into(),
        group: GROUPS.iter().position(|group| *group == template.group).map_or(0, |at| at as i32 + 1),
        parts: ModelRc::new(VecModel::from(parts)),
    }
}

/// Every card, "All" first in the group names.
pub fn cards() -> Vec<GraphicCardData> {
    graphics::catalogue().iter().map(card).collect()
}

/// The shelves' names, "All" first.
pub fn groups() -> Vec<SharedString> {
    std::iter::once(t("graphics.all"))
        .chain(GROUPS.iter().map(|group| {
            t(match *group {
                "lower-thirds" => "graphics.groupLowerThirds",
                "titles" => "graphics.groupTitles",
                "social" => "graphics.groupSocial",
                "callouts" => "graphics.groupCallouts",
                "quotes" => "graphics.groupQuotes",
                _ => "graphics.groupInfo",
            })
        }))
        .map(SharedString::from)
        .collect()
}
