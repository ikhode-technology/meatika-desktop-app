// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! SubRip subtitles: the `.srt` files every Meatika reads and writes - the
//! desktop's Captions panel and the phone's, through the API's
//! `captions.import`.
//!
//! A file is a list of blocks parted by blank lines. Each block is a
//! counter, a timing line - `00:01:02,345 --> 00:01:04,000`, hours,
//! minutes, seconds and milliseconds - and the words, one or more lines.
//! Reading is lenient, as players are: a missing counter, a full stop for
//! the comma, a byte-order mark, Windows line ends and whatever follows
//! the end time on its line are all taken. A block with no timing line is
//! passed over.
//!
//! Times are kept in ticks; a millisecond is a whole number of them, so a
//! file read and written again keeps every time it had.

use meatika_doc::{TICKS_PER_SECOND, Tick};

/// Ticks in a millisecond.
const TICKS_PER_MS: i64 = TICKS_PER_SECOND / 1000;

/// One subtitle: when it comes up and goes, and its words, a line break
/// between each of its lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    /// When it comes up.
    pub start: Tick,
    /// When it goes.
    pub end: Tick,
    /// Its words, a line break between each of its lines.
    pub text: String,
}

/// Every cue in a file's text, in the file's order. Text with no timing
/// line in it has no cues.
pub fn parse(text: &str) -> Vec<Cue> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut cues = Vec::new();
    let mut lines = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .peekable();
    while lines.peek().is_some() {
        // One block: everything up to the next blank line.
        let mut block = Vec::new();
        for line in lines.by_ref() {
            if line.trim().is_empty() {
                if block.is_empty() {
                    continue;
                }
                break;
            }
            block.push(line);
        }
        let Some(at) = block.iter().position(|line| timing(line).is_some()) else {
            continue;
        };
        let Some((start, end)) = timing(block[at]) else {
            continue;
        };
        let words: Vec<String> = block[at + 1..]
            .iter()
            .map(|line| untagged(line.trim_end()))
            .collect();
        cues.push(Cue {
            start,
            end,
            text: words.join("\n"),
        });
    }
    cues
}

/// A line without the markup subtitle files put in it: `<i>`, `<b>`,
/// WebVTT's `<c.yellow>` and word times `<00:01.500>`, and the `{...}`
/// overrides of ASS.
fn untagged(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut depth: Option<char> = None;
    for c in line.chars() {
        match (depth, c) {
            (None, '<') => depth = Some('>'),
            (None, '{') => depth = Some('}'),
            (Some(close), c) if c == close => depth = None,
            (Some(_), _) => {}
            (None, c) => out.push(c),
        }
    }
    out.trim().to_owned()
}

/// The subtitle formats read, by the extension a file is named with.
pub const EXTENSIONS: [&str; 6] = ["srt", "vtt", "ass", "ssa", "lrc", "sbv"];

/// Every cue in a subtitle file's text, read as the format its extension
/// names: SubRip and WebVTT, ASS and SSA, LRC lyrics and YouTube's SBV.
/// An extension not known is read as SubRip.
pub fn parse_as(extension: &str, text: &str) -> Vec<Cue> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match extension.to_ascii_lowercase().as_str() {
        "ass" | "ssa" => parse_ass(text),
        "lrc" => parse_lrc(text),
        "sbv" => parse_sbv(text),
        _ => parse(text),
    }
}

/// ASS and SSA: each `Dialogue:` line of the events, its start and end
/// the second and third fields and its words the last, `\N` a line break.
fn parse_ass(text: &str) -> Vec<Cue> {
    let mut fields = 10;
    let mut cues = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(format) = line.strip_prefix("Format:") {
            fields = format.split(',').count().max(3);
            continue;
        }
        let Some(rest) = line.strip_prefix("Dialogue:") else {
            continue;
        };
        let parts: Vec<&str> = rest.splitn(fields, ',').collect();
        if parts.len() < fields {
            continue;
        }
        let (Some(start), Some(end)) = (time(parts[1].trim()), time(parts[2].trim())) else {
            continue;
        };
        let words = parts[fields - 1].replace("\\N", "\n").replace("\\n", "\n");
        let lines: Vec<String> = words.lines().map(untagged).collect();
        cues.push(Cue { start, end, text: lines.join("\n") });
    }
    cues.sort_by_key(|cue| cue.start);
    cues
}

/// LRC lyrics: `[mm:ss.xx]` before each line, which lasts until the next
/// one starts; the last, three seconds. Enhanced LRC's word times
/// `<mm:ss.xx>` are left out.
fn parse_lrc(text: &str) -> Vec<Cue> {
    let mut timed: Vec<(Tick, String)> = Vec::new();
    for line in text.lines().map(str::trim) {
        let mut rest = line;
        let mut starts = Vec::new();
        while let Some(inner) = rest.strip_prefix('[') {
            let Some((stamp, after)) = inner.split_once(']') else {
                break;
            };
            match time(stamp.trim()) {
                Some(at) => starts.push(at),
                None => break,
            }
            rest = after;
        }
        let words = untagged(rest);
        for at in starts {
            timed.push((at, words.clone()));
        }
    }
    timed.sort_by_key(|(at, _)| *at);
    let mut cues = Vec::new();
    for (index, (start, words)) in timed.iter().enumerate() {
        if words.is_empty() {
            continue;
        }
        let end = timed
            .get(index + 1)
            .map(|(next, _)| *next)
            .unwrap_or_else(|| Tick::new(start.get() + 3 * TICKS_PER_SECOND));
        cues.push(Cue { start: *start, end, text: words.clone() });
    }
    cues
}

/// YouTube's SBV: a `0:00:01.000,0:00:03.000` line, then the words, then
/// a blank line.
fn parse_sbv(text: &str) -> Vec<Cue> {
    let arrowed: String = text
        .lines()
        .map(|line| {
            let line = line.trim_end_matches('\r');
            match line.split_once(',') {
                Some((from, to)) if time(from.trim()).is_some() && time(to.trim()).is_some() => {
                    format!("{} --> {}", from.trim(), to.trim())
                }
                _ => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    parse(&arrowed)
}

/// The two times of a timing line, if it is one.
fn timing(line: &str) -> Option<(Tick, Tick)> {
    let (from, rest) = line.split_once("-->")?;
    let to = rest.split_whitespace().next()?;
    Some((time(from.trim())?, time(to)?))
}

/// `HH:MM:SS,mmm` - or with a full stop - as a tick. The hours may be
/// any number of digits, and the fraction fewer than three.
fn time(text: &str) -> Option<Tick> {
    let (clock, fraction) = text.split_once([',', '.']).unwrap_or((text, "0"));
    let parts: Vec<&str> = clock.split(':').collect();
    // WebVTT leaves the hours off a time under an hour: `01:02.345`.
    let (hours, minutes, seconds) = match parts.as_slice() {
        [h, m, s] => (*h, *m, *s),
        [m, s] => ("0", *m, *s),
        _ => return None,
    };
    let number = |digits: &str| -> Option<i64> {
        (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
    };
    let (hours, minutes, seconds) = (number(hours)?, number(minutes)?, number(seconds)?);
    let fraction = fraction.get(..fraction.len().min(3))?;
    let millis = number(fraction)? * 10_i64.pow(3 - fraction.len() as u32);
    let total = ((hours * 60 + minutes) * 60 + seconds)
        .checked_mul(1000)?
        .checked_add(millis)?;
    Some(Tick::new(total.checked_mul(TICKS_PER_MS)?))
}

/// A tick as `HH:MM:SS,mmm`, to the nearest millisecond; before zero is
/// zero.
fn clock(t: Tick) -> String {
    let millis = (t.get().max(0) + TICKS_PER_MS / 2) / TICKS_PER_MS;
    let (seconds, millis) = (millis / 1000, millis % 1000);
    format!(
        "{:02}:{:02}:{:02},{millis:03}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Cues as a SubRip file, numbered from one. A blank line inside a cue's
/// words would end it early in any reader, so it is left out.
pub fn write(cues: &[Cue]) -> String {
    let mut out = String::new();
    for (index, cue) in cues.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n",
            index + 1,
            clock(cue.start),
            clock(cue.end)
        ));
        for line in cue.text.lines().filter(|line| !line.trim().is_empty()) {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// Cues as a WebVTT file, for the web's players: the same cues as
/// [`write`], under the `WEBVTT` line, timed with a dot.
pub fn write_vtt(cues: &[Cue]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for cue in cues {
        out.push_str(&format!(
            "{} --> {}\n",
            clock(cue.start).replace(',', "."),
            clock(cue.end).replace(',', ".")
        ));
        // "-->" may not appear in a cue's words.
        for line in cue.text.lines().filter(|line| !line.trim().is_empty()) {
            out.push_str(&line.replace("-->", "->"));
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// Cues as captions where the file times them, the empty ones left out.
/// A cue shorter than a clip can be gets the shortest a clip is.
pub fn to_captions(cues: Vec<Cue>) -> Vec<meatika_doc::commands::Cue> {
    cues.into_iter()
        .filter(|cue| !cue.text.trim().is_empty())
        .map(|cue| meatika_doc::commands::Cue {
            start: cue.start,
            len: (cue.end - cue.start)
                .to_len()
                .unwrap_or(meatika_doc::commands::MIN_LEN),
            words: cue.text.trim().to_owned(),
            times: Vec::new(),
            heard: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_subtitle_format_reads() {
        let s = |ms: i64| Tick::new(ms * TICKS_PER_MS);
        let vtt = "WEBVTT\n\n00:01.000 --> 00:02.500 align:start\n<c.yellow>Hello</c> <i>there</i>\n";
        assert_eq!(parse_as("vtt", vtt), vec![Cue { start: s(1000), end: s(2500), text: "Hello there".into() }]);
        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.50,0:00:03.00,Default,,0,0,0,,{\\b1}Hi, you\\Nthere\n";
        assert_eq!(parse_as("ass", ass), vec![Cue { start: s(1500), end: s(3000), text: "Hi, you\nthere".into() }]);
        let lrc = "[ar:Someone]\n[00:01.00]First <00:01.50>line\n[00:04.00]Second\n";
        assert_eq!(
            parse_as("lrc", lrc),
            vec![
                Cue { start: s(1000), end: s(4000), text: "First line".into() },
                Cue { start: s(4000), end: s(7000), text: "Second".into() },
            ]
        );
        let sbv = "0:00:01.000,0:00:02.000\nOne\n\n0:00:02.000,0:00:03.000\nTwo\n";
        assert_eq!(parse_as("sbv", sbv).len(), 2);
    }

    use super::*;

    fn ms(millis: i64) -> Tick {
        Tick::new(millis * TICKS_PER_MS)
    }

    #[test]
    fn a_webvtt_file_reads_back_as_the_cues_written() {
        let cues = vec![
            Cue {
                start: ms(1000),
                end: ms(2500),
                text: "Hello\nthere".into(),
            },
            Cue {
                start: ms(62_050),
                end: ms(63_000),
                text: "A --> B".into(),
            },
        ];
        let text = write_vtt(&cues);
        assert!(text.starts_with("WEBVTT\n\n00:00:01.000 --> 00:00:02.500\nHello\nthere\n"));
        let back = parse(&text);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], cues[0]);
        assert_eq!(back[1].start, cues[1].start);
        assert_eq!(back[1].text, "A -> B");
    }

    #[test]
    fn a_file_reads_as_its_cues() {
        let cues = parse(
            "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\nthere\r\n\r\n\
             2\r\n00:01:02.05 --> 00:01:03,000 X1:10 X2:20\r\nAgain\r\n",
        );
        assert_eq!(
            cues,
            vec![
                Cue {
                    start: ms(1000),
                    end: ms(2500),
                    text: "Hello\nthere".into(),
                },
                Cue {
                    start: ms(62_050),
                    end: ms(63_000),
                    text: "Again".into(),
                },
            ]
        );
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        let cues = vec![
            Cue {
                start: ms(1000),
                end: ms(1100),
                text: "Olá\nAção".into(),
            },
            Cue {
                start: ms(3_725_000),
                end: ms(3_726_001),
                text: "Fim".into(),
            },
        ];
        let text = write(&cues);
        assert!(text.starts_with("1\n00:00:01,000 --> 00:00:01,100\nOlá\nAção\n\n2\n01:02:05,000"));
        assert_eq!(parse(&text), cues);
    }

    #[test]
    fn a_blank_line_inside_words_is_not_written_and_junk_has_no_cues() {
        let cue = Cue {
            start: ms(0),
            end: ms(1000),
            text: "One\n\nTwo".into(),
        };
        assert_eq!(parse(&write(&[cue]))[0].text, "One\nTwo");
        assert!(parse("not subtitles at all\n\nreally").is_empty());
        assert!(parse("").is_empty());
        assert!(parse("1\n00:00:xx,000 --> 00:00:01,000\nNo\n").is_empty());
    }
}
