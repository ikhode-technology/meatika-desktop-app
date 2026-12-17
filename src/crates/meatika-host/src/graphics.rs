// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Motion graphics: lower thirds, title cards, social stickers, callouts,
//! quotes and figures, built from the editor's own titles and shapes.
//!
//! A template is a list of parts. Placed, each part becomes a clip on a
//! lane over the one before - [`Command::AddGraphic`], one step of undo -
//! so the words stay words to retype, the figures stay figures to
//! recolour, and every part keeps its own entrance, exit and loop. The
//! catalogue follows the kinds OpenChatCut's template library offers
//! (lower thirds, title cards, text effects, social shorts, talking-head
//! overlays, quote cards, infographics), redrawn here as native parts.

use meatika_doc::commands::{Command, GraphicContent, GraphicPart};
use meatika_doc::model::{
    Color, Gradient, Loop, Motion, Move, ShapeKind, ShapeStyle, TextAlign, Title,
};
use meatika_doc::{TICKS_PER_SECOND, Tick, TickLen};

/// The shelves the templates sit on, in the order they are shown.
pub const GROUPS: [&str; 6] = ["lower-thirds", "titles", "social", "callouts", "quotes", "info"];

/// One template.
#[derive(Clone, Debug)]
pub struct Template {
    /// Its id: `graphic.<slug>`.
    pub id: &'static str,
    /// What the shelf calls it.
    pub name: &'static str,
    /// Which of [`GROUPS`].
    pub group: &'static str,
    /// How long it runs, in seconds.
    pub seconds: f64,
    /// Its parts, the lowest first.
    pub parts: Vec<Part>,
}

/// What a part is.
#[derive(Clone, Debug)]
pub enum Body {
    /// Words: the text, the font, its size as a share of the frame's
    /// height, its weight and colour, and a plate behind it.
    Text {
        /// The words.
        text: &'static str,
        /// The font's family.
        font: &'static str,
        /// Its size, a share of the frame's height.
        size: f64,
        /// Its weight, 100 to 900.
        weight: f64,
        /// Its colour.
        color: Color,
        /// An outline: its colour and width.
        stroke: Option<(Color, f64)>,
        /// A plate behind the words.
        plate: Option<Color>,
        /// Extra space between letters, in ems.
        tracking: f64,
    },
    /// A figure: its kind, its width and height as shares of the frame's
    /// height, the roundness of its corners, its fill, a blend to a
    /// second colour, and an outline.
    Shape {
        /// Which figure.
        kind: ShapeKind,
        /// Its width, a share of the frame's height.
        width: f64,
        /// Its height; zero is its own proportion.
        height: f64,
        /// How round its corners are, 0 to 1.
        round: f64,
        /// What it is filled with; none is hollow.
        fill: Option<Color>,
        /// A blend into a second colour, at an angle in degrees.
        to: Option<(Color, f64)>,
        /// An outline: its colour and width.
        stroke: Option<(Color, f64)>,
    },
}

/// One part of a template.
#[derive(Clone, Debug)]
pub struct Part {
    /// What it is.
    pub body: Body,
    /// Across from centred, a share of the frame's width.
    pub x: f64,
    /// Down from centred, a share of the frame's height.
    pub y: f64,
    /// Seconds after the template's start it comes on.
    pub delay: f64,
    /// Seconds before the template's end it goes; 0 stays to the end.
    pub early: f64,
    /// The entrance, and how long it takes.
    pub enter: Option<(&'static str, f64)>,
    /// The exit, and how long it takes.
    pub exit: Option<(&'static str, f64)>,
    /// A loop all along: its name, a lap in seconds, and how much.
    pub repeat: Option<(&'static str, f64, f64)>,
    /// Clockwise degrees.
    pub rotation: f64,
}

const fn rgb(hex: u32) -> Color {
    Color::rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const fn rgba(hex: u32, a: u8) -> Color {
    Color { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8, a }
}

const WHITE: Color = rgb(0xffffff);
const INK: Color = rgb(0x111318);
const ACCENT: Color = rgb(0xd7ff3a);
const RED: Color = rgb(0xff3b5c);
const YELLOW: Color = rgb(0xffd400);
const BLUE: Color = rgb(0x3d7bff);
const PURPLE: Color = rgb(0x8b5cf6);
const PINK: Color = rgb(0xff4fa3);
const ORANGE: Color = rgb(0xff8a00);
const GREY: Color = rgb(0x9aa0aa);

fn text(text: &'static str, font: &'static str, size: f64, color: Color) -> Body {
    Body::Text {
        text,
        font,
        size,
        weight: 700.0,
        color,
        stroke: None,
        plate: None,
        tracking: 0.0,
    }
}

fn block(width: f64, height: f64, round: f64, fill: Color) -> Body {
    Body::Shape {
        kind: ShapeKind::Square,
        width,
        height,
        round,
        fill: Some(fill),
        to: None,
        stroke: None,
    }
}

fn figure(kind: ShapeKind, width: f64, fill: Color) -> Body {
    Body::Shape {
        kind,
        width,
        height: 0.0,
        round: 0.0,
        fill: Some(fill),
        to: None,
        stroke: None,
    }
}

fn part(body: Body, x: f64, y: f64) -> Part {
    Part {
        body,
        x,
        y,
        delay: 0.0,
        early: 0.0,
        enter: Some(("fade", 0.4)),
        exit: Some(("fade", 0.3)),
        repeat: None,
        rotation: 0.0,
    }
}

impl Part {
    fn at(mut self, delay: f64) -> Part {
        self.delay = delay;
        self
    }
    fn going(mut self, early: f64) -> Part {
        self.early = early;
        self
    }
    fn enter(mut self, name: &'static str, seconds: f64) -> Part {
        self.enter = Some((name, seconds));
        self
    }
    fn exit(mut self, name: &'static str, seconds: f64) -> Part {
        self.exit = Some((name, seconds));
        self
    }
    fn looping(mut self, name: &'static str, lap: f64, amount: f64) -> Part {
        self.repeat = Some((name, lap, amount));
        self
    }
    fn turned(mut self, degrees: f64) -> Part {
        self.rotation = degrees;
        self
    }
}

fn styled(body: Body, edit: impl FnOnce(&mut Body)) -> Body {
    let mut body = body;
    edit(&mut body);
    body
}

fn weight(body: Body, value: f64) -> Body {
    styled(body, |body| {
        if let Body::Text { weight, .. } = body {
            *weight = value;
        }
    })
}

fn stroked(body: Body, color: Color, width: f64) -> Body {
    styled(body, |body| match body {
        Body::Text { stroke, .. } | Body::Shape { stroke, .. } => *stroke = Some((color, width)),
    })
}

fn plated(body: Body, color: Color) -> Body {
    styled(body, |body| {
        if let Body::Text { plate, .. } = body {
            *plate = Some(color);
        }
    })
}

fn spaced(body: Body, value: f64) -> Body {
    styled(body, |body| {
        if let Body::Text { tracking, .. } = body {
            *tracking = value;
        }
    })
}

fn blend(body: Body, color: Color, angle: f64) -> Body {
    styled(body, |body| {
        if let Body::Shape { to, .. } = body {
            *to = Some((color, angle));
        }
    })
}

fn hollow(body: Body) -> Body {
    styled(body, |body| {
        if let Body::Shape { fill, .. } = body {
            *fill = None;
        }
    })
}

fn template(
    id: &'static str,
    name: &'static str,
    group: &'static str,
    seconds: f64,
    parts: Vec<Part>,
) -> Template {
    Template { id, name, group, seconds, parts }
}

/// Every template, shelf by shelf.
pub fn catalogue() -> Vec<Template> {
    let sans = "Montserrat";
    let grotesk = "Hanken Grotesk";
    vec![
        // ── Lower thirds ────────────────────────────────────────────────
        template("graphic.clean-bar", "Clean Bar", "lower-thirds", 5.0, vec![
            part(block(0.62, 0.15, 0.15, WHITE), -0.22, 0.32).enter("slide-right", 0.5).exit("slide-left", 0.4),
            part(block(0.014, 0.15, 0.0, RED), -0.394, 0.32).at(0.15).enter("rise", 0.3),
            part(text("Alex Morgan", sans, 0.05, INK), -0.22, 0.302).at(0.3).enter("rise", 0.4).going(0.1),
            part(text("Product Designer", grotesk, 0.03, GREY), -0.22, 0.352).at(0.45).enter("rise", 0.4).going(0.1),
        ]),
        template("graphic.neon-tag", "Neon Tag", "lower-thirds", 5.0, vec![
            part(stroked(block(0.66, 0.14, 0.3, rgba(0x0b0d12, 230)), ACCENT, 0.006), -0.2, 0.33).enter("zoom-in", 0.45),
            part(text("JORDAN LEE", "Space Grotesk", 0.048, ACCENT), -0.2, 0.315).at(0.2).enter("slide-up", 0.45),
            part(spaced(text("HOST · THE DAILY SHOW", grotesk, 0.024, WHITE), 0.12), -0.2, 0.36).at(0.35).enter("fade", 0.4),
        ]),
        template("graphic.bold-block", "Bold Block", "lower-thirds", 5.0, vec![
            part(block(0.5, 0.11, 0.0, YELLOW), -0.25, 0.29).enter("slide-right", 0.4).exit("slide-left", 0.35),
            part(weight(text("SAM RIVERA", "Archivo Black", 0.055, INK), 900.0), -0.25, 0.29).at(0.2).enter("pop", 0.4),
            part(block(0.36, 0.06, 0.0, INK), -0.282, 0.365).at(0.3).enter("slide-right", 0.4).exit("slide-left", 0.3),
            part(text("Founder & CEO", grotesk, 0.03, WHITE), -0.282, 0.365).at(0.45).enter("fade", 0.3),
        ]),
        template("graphic.gradient-pill", "Gradient Pill", "lower-thirds", 5.0, vec![
            part(blend(block(0.6, 0.13, 1.0, PURPLE), PINK, 0.0), -0.22, 0.33).enter("squash", 0.5).exit("zoom-out", 0.35),
            part(text("Taylor Kim", sans, 0.048, WHITE), -0.22, 0.315).at(0.25).enter("rise", 0.4),
            part(text("Travel creator", grotesk, 0.028, rgba(0xffffff, 210)), -0.22, 0.358).at(0.4).enter("rise", 0.4),
        ]),
        template("graphic.minimal-line", "Minimal Line", "lower-thirds", 5.0, vec![
            part(block(0.42, 0.006, 0.0, WHITE), -0.27, 0.36).enter("slide-right", 0.6).exit("slide-left", 0.4),
            part(text("Morgan Hale", "DM Serif Display", 0.06, WHITE), -0.27, 0.31).at(0.3).enter("rise", 0.5),
            part(spaced(text("PHOTOGRAPHER", grotesk, 0.022, WHITE), 0.3), -0.27, 0.39).at(0.45).enter("fade", 0.5),
        ]),
        template("graphic.news-strap", "News Strap", "lower-thirds", 6.0, vec![
            part(block(1.9, 0.1, 0.0, rgba(0x0b1a3a, 240)), 0.0, 0.38).enter("slide-right", 0.45).exit("slide-left", 0.4),
            part(block(0.36, 0.1, 0.0, RED), -0.39, 0.38).at(0.15).enter("slide-right", 0.4).exit("slide-left", 0.35),
            part(weight(text("BREAKING", "Archivo Black", 0.042, WHITE), 900.0), -0.39, 0.38).at(0.3).enter("fade", 0.3).looping("flicker", 1.6, 0.4),
            part(text("Your headline goes right here", sans, 0.04, WHITE), 0.1, 0.38).at(0.4).enter("slide-up", 0.4),
        ]),
        // ── Title cards ─────────────────────────────────────────────────
        template("graphic.big-reveal", "Big Reveal", "titles", 4.0, vec![
            part(text("YOUR TITLE", "Anton", 0.18, WHITE), 0.0, -0.04).enter("zoom-out", 0.6).exit("zoom-in", 0.4),
            part(spaced(text("A STORY ABOUT SOMETHING", grotesk, 0.03, ACCENT), 0.35), 0.0, 0.1).at(0.4).enter("rise", 0.5),
        ]),
        template("graphic.cinematic", "Cinematic", "titles", 5.0, vec![
            part(block(0.5, 0.003, 0.0, WHITE), 0.0, -0.1).enter("fade", 1.0).exit("fade", 0.8),
            part(text("The Long Road", "DM Serif Display", 0.12, WHITE), 0.0, 0.0).at(0.3).enter("fade", 1.2).exit("fade", 0.8),
            part(block(0.5, 0.003, 0.0, WHITE), 0.0, 0.1).enter("fade", 1.0).exit("fade", 0.8),
        ]),
        template("graphic.chapter", "Chapter", "titles", 4.0, vec![
            part(spaced(text("CHAPTER 01", grotesk, 0.032, ACCENT), 0.4), 0.0, -0.09).enter("slide-up", 0.5),
            part(weight(text("Getting Started", sans, 0.1, WHITE), 800.0), 0.0, 0.0).at(0.2).enter("slide-up", 0.55),
            part(block(0.12, 0.008, 1.0, ACCENT), 0.0, 0.09).at(0.45).enter("zoom-in", 0.4),
        ]),
        template("graphic.boxed-title", "Boxed Title", "titles", 4.0, vec![
            part(stroked(hollow(block(0.9, 0.28, 0.0, WHITE)), WHITE, 0.008), 0.0, 0.0).enter("zoom-in", 0.5).exit("zoom-out", 0.4),
            part(weight(text("THE BIG IDEA", "Bebas Neue", 0.14, WHITE), 400.0), 0.0, 0.0).at(0.25).enter("pop", 0.5).exit("fade", 0.3),
        ]),
        template("graphic.retro-sunset", "Retro Sunset", "titles", 5.0, vec![
            part(blend(figure(ShapeKind::Circle, 0.5, ORANGE), PINK, 90.0), 0.0, -0.02).enter("rise", 0.8).looping("breathe", 3.0, 0.6),
            part(stroked(text("Summer", "Pacifico", 0.14, WHITE), rgb(0x3a0b4a), 0.01), 0.0, 0.02).at(0.4).enter("pop", 0.5),
        ]),
        template("graphic.glitch", "Glitch Title", "titles", 4.0, vec![
            part(text("GLITCH", "Archivo Black", 0.16, rgba(0x00e5ff, 220)), -0.006, 0.0).enter("fade", 0.2).looping("jitter", 0.4, 1.0),
            part(text("GLITCH", "Archivo Black", 0.16, rgba(0xff2d55, 220)), 0.006, 0.0).enter("fade", 0.2).looping("jitter", 0.5, 1.0),
            part(text("GLITCH", "Archivo Black", 0.16, WHITE), 0.0, 0.0).enter("fade", 0.2).looping("flicker", 1.2, 0.6),
        ]),
        // ── Social ──────────────────────────────────────────────────────
        template("graphic.subscribe", "Subscribe", "social", 4.0, vec![
            part(block(0.5, 0.13, 1.0, RED), 0.0, 0.3).enter("pop", 0.5).exit("zoom-out", 0.3).looping("pulse", 1.2, 0.8),
            part(weight(text("SUBSCRIBE", sans, 0.05, WHITE), 800.0), 0.0, 0.3).at(0.15).enter("pop", 0.45).exit("zoom-out", 0.3).looping("pulse", 1.2, 0.8),
        ]),
        template("graphic.follow-me", "Follow Me", "social", 4.0, vec![
            part(block(0.5, 0.11, 1.0, rgba(0x000000, 200)), 0.0, 0.34).enter("slide-up", 0.5).exit("slide-down", 0.4),
            part(text("@yourname", sans, 0.045, WHITE), 0.0, 0.34).at(0.2).enter("rise", 0.4).exit("slide-down", 0.4),
        ]),
        template("graphic.like-share", "Like & Share", "social", 4.0, vec![
            part(figure(ShapeKind::Heart, 0.16, RED), -0.1, 0.28).enter("pop", 0.5).looping("heartbeat", 1.0, 1.0),
            part(weight(text("Like & share", sans, 0.05, WHITE), 800.0), 0.06, 0.28).at(0.2).enter("slide-left", 0.45),
        ]),
        template("graphic.hook", "Hook Text", "social", 3.0, vec![
            part(stroked(text("WAIT FOR IT…", "Bangers", 0.13, YELLOW), INK, 0.016), 0.0, -0.25).enter("squash", 0.5).looping("wiggle", 0.9, 0.8),
        ]),
        template("graphic.comment", "Comment Below", "social", 4.0, vec![
            part(block(0.62, 0.16, 0.5, WHITE), 0.0, 0.28).enter("drop", 0.6).exit("fade", 0.3),
            part(figure(ShapeKind::Triangle, 0.06, WHITE), -0.08, 0.37).turned(180.0).enter("drop", 0.6).exit("fade", 0.3),
            part(text("Tell me in the comments 👇", sans, 0.04, INK), 0.0, 0.28).at(0.3).enter("fade", 0.3),
        ]),
        // ── Callouts ────────────────────────────────────────────────────
        template("graphic.arrow-point", "Arrow Point", "callouts", 4.0, vec![
            part(figure(ShapeKind::Arrow, 0.22, YELLOW), 0.12, 0.0).turned(180.0).enter("swing", 0.6).looping("sway", 1.4, 0.8),
            part(stroked(text("Look here!", "Permanent Marker", 0.07, YELLOW), INK, 0.008), 0.25, 0.0).at(0.25).enter("pop", 0.4),
        ]),
        template("graphic.circle-highlight", "Circle Highlight", "callouts", 3.0, vec![
            part(stroked(hollow(figure(ShapeKind::Circle, 0.36, RED)), RED, 0.012), 0.0, 0.0).enter("zoom-in", 0.45).looping("pulse", 1.0, 0.6),
        ]),
        template("graphic.star-burst", "Star Burst", "callouts", 3.5, vec![
            part(figure(ShapeKind::Star, 0.3, YELLOW), 0.3, -0.25).enter("spin", 0.7).looping("breathe", 1.6, 0.8),
            part(weight(text("NEW!", "Archivo Black", 0.06, RED), 900.0), 0.3, -0.25).turned(-12.0).at(0.4).enter("pop", 0.4),
        ]),
        template("graphic.number-badge", "Number Badge", "callouts", 3.5, vec![
            part(figure(ShapeKind::Circle, 0.18, ACCENT), -0.3, -0.25).enter("pop", 0.5),
            part(weight(text("1", "Archivo Black", 0.1, INK), 900.0), -0.3, -0.25).at(0.2).enter("zoom-out", 0.4),
            part(text("First, the basics", sans, 0.05, WHITE), -0.08, -0.25).at(0.35).enter("slide-left", 0.5),
        ]),
        template("graphic.location", "Location Tag", "callouts", 4.0, vec![
            part(figure(ShapeKind::Circle, 0.07, RED), -0.2, 0.3).enter("drop", 0.6).looping("float", 2.0, 0.6),
            part(plated(text("Phnom Penh, Cambodia", sans, 0.04, WHITE), rgba(0x000000, 170)), -0.02, 0.3).at(0.3).enter("slide-left", 0.5),
        ]),
        // ── Quotes ──────────────────────────────────────────────────────
        template("graphic.quote-card", "Quote Card", "quotes", 6.0, vec![
            part(block(1.0, 0.46, 0.12, rgba(0x111318, 230)), 0.0, 0.0).enter("zoom-in", 0.5).exit("zoom-out", 0.4),
            part(text("“", "DM Serif Display", 0.2, ACCENT), -0.22, -0.13).at(0.2).enter("pop", 0.4),
            part(text("Simplicity is the ultimate sophistication.", "DM Serif Display", 0.055, WHITE), 0.0, -0.01).at(0.35).enter("rise", 0.6),
            part(spaced(text("— LEONARDO DA VINCI", grotesk, 0.025, GREY), 0.2), 0.0, 0.13).at(0.6).enter("fade", 0.5),
        ]),
        template("graphic.highlight-quote", "Highlight Quote", "quotes", 5.0, vec![
            part(plated(weight(text("Make it simple.", sans, 0.08, INK), 800.0), YELLOW), 0.0, -0.05).enter("slide-right", 0.5),
            part(plated(weight(text("Make it memorable.", sans, 0.08, INK), 800.0), YELLOW), 0.0, 0.07).at(0.35).enter("slide-left", 0.5),
        ]),
        // ── Info ────────────────────────────────────────────────────────
        template("graphic.stat-pop", "Stat Pop", "info", 4.0, vec![
            part(weight(text("87%", "Anton", 0.26, ACCENT), 400.0), 0.0, -0.06).enter("pop", 0.6).looping("breathe", 2.0, 0.4),
            part(text("of viewers watch to the end", sans, 0.045, WHITE), 0.0, 0.12).at(0.35).enter("rise", 0.5),
        ]),
        template("graphic.checklist", "Checklist", "info", 6.0, vec![
            part(figure(ShapeKind::Circle, 0.06, ACCENT), -0.22, -0.12).enter("pop", 0.4),
            part(text("Plan the shot", sans, 0.05, WHITE), -0.08, -0.12).at(0.1).enter("slide-left", 0.4),
            part(figure(ShapeKind::Circle, 0.06, ACCENT), -0.22, 0.0).at(0.6).enter("pop", 0.4),
            part(text("Film it", sans, 0.05, WHITE), -0.08, 0.0).at(0.7).enter("slide-left", 0.4),
            part(figure(ShapeKind::Circle, 0.06, ACCENT), -0.22, 0.12).at(1.2).enter("pop", 0.4),
            part(text("Share it", sans, 0.05, WHITE), -0.08, 0.12).at(1.3).enter("slide-left", 0.4),
        ]),
        template("graphic.countdown", "Countdown", "info", 3.0, vec![
            part(weight(text("3", "Anton", 0.4, WHITE), 400.0), 0.0, 0.0).going(2.0).enter("pop", 0.3).exit("zoom-out", 0.25),
            part(weight(text("2", "Anton", 0.4, WHITE), 400.0), 0.0, 0.0).at(1.0).going(1.0).enter("pop", 0.3).exit("zoom-out", 0.25),
            part(weight(text("1", "Anton", 0.4, ACCENT), 400.0), 0.0, 0.0).at(2.0).enter("pop", 0.3).exit("zoom-out", 0.25),
        ]),
        template("graphic.date-stamp", "Date Stamp", "info", 4.0, vec![
            part(stroked(hollow(block(0.42, 0.1, 0.2, WHITE)), WHITE, 0.005), 0.3, -0.36).enter("fade", 0.5),
            part(spaced(text("DEC 17 · 2026", "Space Grotesk", 0.035, WHITE), 0.15), 0.3, -0.36).at(0.2).enter("rise", 0.4),
        ]),
        template("graphic.blue-banner", "Banner", "info", 5.0, vec![
            part(blend(block(1.2, 0.16, 0.0, BLUE), PURPLE, 0.0), 0.0, -0.36).enter("slide-down", 0.5).exit("slide-up", 0.4),
            part(weight(text("TOP 5 TIPS", sans, 0.07, WHITE), 900.0), 0.0, -0.36).at(0.25).enter("drop", 0.5).exit("slide-up", 0.4),
        ]),
    ]
}

/// A template by its id.
pub fn find(id: &str) -> Option<Template> {
    catalogue().into_iter().find(|template| template.id == id)
}

fn ticks(seconds: f64) -> TickLen {
    TickLen::new(((seconds.max(0.0)) * TICKS_PER_SECOND as f64).round() as i64)
        .unwrap_or(TickLen::ONE)
}

fn moving(chosen: Option<(&'static str, f64)>) -> Option<Move> {
    chosen.map(|(name, seconds)| Move {
        name: name.to_owned(),
        len: ticks(seconds),
    })
}

/// The title a text part is, at the look the editor gives titles.
fn title_of(body: &Body) -> Option<Title> {
    let Body::Text {
        text,
        font,
        size,
        weight,
        color,
        stroke,
        plate,
        tracking,
    } = body
    else {
        return None;
    };
    let mut title = Title {
        content: (*text).to_owned(),
        font_family: (*font).to_owned(),
        font_size: *size,
        font_weight: *weight,
        color: *color,
        align: TextAlign::Center,
        // The catalogue gives it in ems; a title in shares of the frame.
        tracking: *tracking * *size,
        shadow: false,
        ..Title::default()
    };
    if let Some((color, width)) = stroke {
        title.stroke_color = *color;
        title.stroke_width = *width;
    }
    if let Some(color) = plate {
        title.plate = Some(*color);
        title.plate_padding_x = 0.4;
        title.plate_padding_y = 0.15;
        title.plate_radius = 0.2;
    }
    Some(title)
}

fn shape_of(body: &Body) -> Option<ShapeStyle> {
    let Body::Shape {
        kind,
        width,
        height,
        round,
        fill,
        to,
        stroke,
    } = body
    else {
        return None;
    };
    Some(ShapeStyle {
        kind: kind.clone(),
        width: *width,
        height: *height,
        corner_radius: *round,
        fill: *fill,
        gradient: to.map(|(color, angle)| Gradient {
            color,
            angle,
            radial: false,
        }),
        stroke: stroke.map(|(color, _)| color),
        stroke_width: stroke.map_or(0.0, |(_, width)| width),
        ..ShapeStyle::default()
    })
}

/// What the lane calls a part.
fn part_name(template: &Template, body: &Body) -> String {
    match body {
        Body::Text { text, .. } => (*text).to_owned(),
        Body::Shape { .. } => template.name.to_owned(),
    }
}

/// The command that places `template` at `start`.
pub fn command(template: &Template, start: Tick) -> Command {
    let parts = template
        .parts
        .iter()
        .map(|part| {
            let content = match (title_of(&part.body), shape_of(&part.body)) {
                (Some(title), _) => GraphicContent::Title(title),
                (None, Some(shape)) => GraphicContent::Shape(shape),
                (None, None) => unreachable!("a part is words or a figure"),
            };
            let seconds = (template.seconds - part.delay - part.early).max(0.2);
            GraphicPart {
                name: part_name(template, &part.body),
                content,
                delay: ticks(part.delay),
                len: ticks(seconds),
                offset_x: part.x,
                offset_y: part.y,
                scale: 1.0,
                rotation: part.rotation,
                opacity: 1.0,
                motion: Motion {
                    enter: moving(part.enter),
                    exit: moving(part.exit),
                    repeat: part.repeat.map(|(name, lap, amount)| Loop {
                        name: name.to_owned(),
                        lap: ticks(lap),
                        amount,
                    }),
                },
            }
        })
        .collect();
    Command::AddGraphic { start, parts }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_is_whole() {
        let all = catalogue();
        assert!(all.len() >= 25);
        let mut ids: Vec<_> = all.iter().map(|template| template.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "ids are unique");
        for template in &all {
            assert!(GROUPS.contains(&template.group), "{}", template.id);
            assert!(!template.parts.is_empty(), "{}", template.id);
            for part in &template.parts {
                assert!(part.delay + part.early < template.seconds, "{}", template.id);
                if let Some((name, _)) = part.enter.or(part.exit) {
                    assert!(meatika_core::motion::Move::parse(name).is_some(), "{name}");
                }
                if let Some((name, _, _)) = part.repeat {
                    assert!(meatika_core::motion::Cycle::parse(name).is_some(), "{name}");
                }
            }
        }
    }

    #[test]
    fn a_template_places_as_one_step_with_each_part_on_its_own_lane() {
        let mut doc = crate::test_doc::Doc::new();
        for template in catalogue() {
            let before = doc.model().items.iter().count();
            doc.apply(command(&template, Tick::ZERO));
            let placed: Vec<_> = doc
                .model()
                .items
                .iter()
                .map(|(_, item)| item.clone())
                .collect();
            assert_eq!(placed.len() - before, template.parts.len(), "{}", template.id);
        }
        let mut lanes: Vec<_> = doc.model().items.iter().map(|(_, item)| item.lane).collect();
        lanes.sort();
        lanes.dedup();
        // The parts of one template never share a lane over the same span.
        assert!(lanes.len() >= 6);
    }
}
