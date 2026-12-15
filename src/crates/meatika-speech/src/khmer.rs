// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Khmer captions from the Meatika account: the website's Khmer speech
//! recogniser, run on Meatika's servers with the account's tokens. Whisper
//! hears Khmer poorly at the sizes a laptop runs; this one was made for it.
//!
//! The clip's sound goes up as 16 kHz mono WAV in parts of 2 MB, so one
//! dropped connection sends one part again and no request comes near a
//! proxy's limits; the recogniser runs as a job, asked after every two
//! seconds. Its answer is lines, each timed: a line's words are timed by
//! their share of its letters, as the website does, and laid into captions
//! like any recogniser's.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use meatika_core::Halt;
use meatika_host::AppDirs;
use meatika_host::cloud::{Api, Failure, Part};
use serde::Deserialize;

use crate::JobStage;
use crate::transcribe::Segment;
use crate::words::{Layout, Word, captions};

/// The Khmer recogniser's model id.
pub const ID: &str = "meatika-khmer";

/// The bytes of one part of an upload.
const PART: usize = 2 * 1024 * 1024;

/// How many times a question that may yet be answered is asked.
const ATTEMPTS: u32 = 5;

/// How long a job may take before it is given up on.
const PATIENCE: Duration = Duration::from_secs(60 * 60);

/// How often a job is asked after.
const POLL: Duration = Duration::from_secs(2);

/// Whether the recogniser can be used: someone is signed in.
pub fn available(dirs: &AppDirs) -> bool {
    Api::new(dirs).signed_in()
}

/// 16 kHz mono floats as a 16-bit WAV file's bytes.
pub(crate) fn wav16k(samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        let clamped = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        out.extend_from_slice(&((clamped * 32767.0).round() as i16).to_le_bytes());
    }
    out
}

/// Whether a failure may pass if the question is asked again: no answer,
/// the server's own trouble, a timeout, an upload still being put
/// together, or too many questions at once. Anything else is an answer.
fn passing(failure: &Failure) -> bool {
    match failure {
        Failure::Unreached(_) => true,
        Failure::Refused { status, .. } => *status >= 500 || matches!(status, 408 | 409 | 429),
        _ => false,
    }
}

/// `ask`, asked again with a growing wait while its failure may pass.
fn persist(
    cancel: &AtomicBool,
    mut ask: impl FnMut() -> Result<String, Failure>,
) -> Result<String, Halt> {
    let mut attempt = 1;
    loop {
        match ask() {
            Ok(body) => return Ok(body),
            Err(failure) if attempt < ATTEMPTS && passing(&failure) => {
                log::info!("khmer: asking again ({attempt}): {failure}");
                rest(cancel, Duration::from_millis(1500 * u64::from(attempt)))?;
                attempt += 1;
            }
            Err(failure) => return Err(failure.into()),
        }
    }
}

/// Waits `long`, looking at `cancel` as it does.
fn rest(cancel: &AtomicBool, long: Duration) -> Result<(), Halt> {
    let started = Instant::now();
    while started.elapsed() < long {
        if cancel.load(Ordering::Relaxed) {
            return Err(Halt::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Upload {
    upload_id: String,
    /// The largest part the API takes; the parts are cut to the smaller
    /// of it and [`PART`].
    #[serde(default)]
    max_part_bytes: Option<usize>,
}

/// One line the recogniser heard.
#[derive(Deserialize, Clone, Debug, PartialEq)]
struct Line {
    #[serde(default)]
    text: String,
    start: f64,
    end: f64,
}

#[derive(Deserialize)]
struct Job {
    job_id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    segments: Vec<Line>,
    /// The whole text, for an answer with no timed segments.
    #[serde(default)]
    transcript: String,
    #[serde(default)]
    error: Option<String>,
}

fn read<T: for<'de> Deserialize<'de>>(body: &str) -> Result<T, Halt> {
    serde_json::from_str(body).map_err(|error| {
        Halt::Failed(format!(
            "the Khmer recogniser's answer could not be read: {error}"
        ))
    })
}

/// A path segment from an id the API gave: its letters, digits and dashes.
fn segment(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect()
}

/// The lines' words, each timed by its share of its line's letters.
fn words(lines: &[Line]) -> Vec<Word> {
    let mut out = Vec::new();
    for line in lines {
        let pieces: Vec<&str> = line.text.split_whitespace().collect();
        if pieces.is_empty() || !line.start.is_finite() || !line.end.is_finite() {
            continue;
        }
        let letters: usize = pieces.iter().map(|piece| piece.chars().count()).sum();
        let letters = letters.max(1) as f64;
        let long = (line.end - line.start).max(0.0);
        let mut at = line.start;
        for (index, piece) in pieces.iter().enumerate() {
            let end = if index + 1 == pieces.len() {
                line.end.max(at)
            } else {
                at + long * piece.chars().count() as f64 / letters
            };
            out.push(Word {
                start: at,
                end,
                text: (*piece).to_owned(),
                confidence: 1.0,
                keyword: false,
            });
            at = end;
        }
    }
    out
}

/// Hears the Khmer in `pcm16k`, 16 kHz mono, and lays it into captions
/// timed from its start. Blocks for the whole run.
pub fn transcribe(
    dirs: &AppDirs,
    pcm16k: &[f32],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(JobStage),
) -> Result<Vec<Segment>, Halt> {
    hear(&Api::new(dirs), pcm16k, cancel, progress)
}

fn hear(
    api: &Api,
    pcm16k: &[f32],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(JobStage),
) -> Result<Vec<Segment>, Halt> {
    if !api.signed_in() {
        return Err(Halt::Failed(
            "sign in to Meatika to make Khmer captions".to_owned(),
        ));
    }
    let audio = wav16k(pcm16k);
    let upload: Upload = read(&persist(cancel, || {
        api.post_multipart(
            "/speech/khmer-meatika-asr/uploads",
            &[Part::Text("filename", "audio.wav")],
        )
    })?)?;
    let upload_id = segment(&upload.upload_id);

    // Sending is the first third of the bar; hearing, the rest.
    let part = upload
        .max_part_bytes
        .filter(|most| *most > 0)
        .map_or(PART, |most| most.min(PART));
    let parts: Vec<&[u8]> = audio.chunks(part).collect();
    for (index, part) in parts.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(Halt::Cancelled);
        }
        let done = index as f32 / parts.len() as f32 / 3.0;
        progress(JobStage::Working {
            done,
            next: done + 1.0 / parts.len() as f32 / 3.0,
        });
        let path = format!("/speech/khmer-meatika-asr/uploads/{upload_id}/parts/{index}");
        persist(cancel, || api.put_bytes(&path, part))?;
    }

    let total = parts.len().to_string();
    // Asked again safely: the API answers one upload with one job.
    let mut job: Job = read(&persist(cancel, || {
        api.post_multipart(
            "/speech/khmer-meatika-asr/jobs",
            &[
                Part::Text("upload_id", &upload_id),
                Part::Text("total_parts", &total),
            ],
        )
    })?)?;
    let started = Instant::now();
    let mut done = 1.0_f32 / 3.0;
    while job.status == "processing" || job.status == "queued" {
        if started.elapsed() > PATIENCE {
            return Err(Halt::Failed(
                "the Khmer recogniser took too long".to_owned(),
            ));
        }
        done += (0.95 - done) * 0.05;
        progress(JobStage::Working {
            done,
            next: (done + 0.05).min(0.95),
        });
        rest(cancel, POLL)?;
        let path = format!("/speech/khmer-meatika-asr/jobs/{}", segment(&job.job_id));
        match api.get(&path) {
            Ok(body) => job = read(&body)?,
            // The job goes on at the API whatever happens to one question;
            // one it no longer knows of was lost with a restart.
            Err(Failure::Refused { status: 404, .. }) => {
                return Err(Halt::Failed(
                    "the Khmer recogniser lost the job (its server restarted): try again"
                        .to_owned(),
                ));
            }
            Err(failure) if passing(&failure) => {
                log::info!("khmer: no answer about the job, asking again: {failure}");
            }
            Err(failure) => return Err(failure.into()),
        }
    }
    if job.status != "done" && job.status != "completed" {
        return Err(Halt::Failed(
            job.error
                .filter(|why| !why.trim().is_empty())
                .unwrap_or_else(|| "the Khmer recogniser failed".to_owned()),
        ));
    }
    progress(JobStage::Working {
        done: 1.0,
        next: 1.0,
    });
    // An answer with the text and no times: the text over the whole sound.
    if job.segments.is_empty() && !job.transcript.trim().is_empty() {
        job.segments.push(Line {
            text: job.transcript.clone(),
            start: 0.0,
            end: pcm16k.len() as f64 / 16_000.0,
        });
    }
    Ok(captions(&words(&job.segments), Layout::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apis_answer_reads_as_timed_words() {
        // The answer the API gives, as the website receives it.
        let body = r#"{
            "transcript": "កាពីព្រែននី មានទស្សនៈ",
            "segments": [
                {"text": "កាពី", "start": 0.0, "end": 0.3015904017857143, "score": null},
                {"text": "ព្រែន", "start": 0.3015904017857143, "end": 0.5026506696428571, "score": null},
                {"text": "នី ", "start": 0.5026506696428571, "end": 0.6836049107142856, "score": null},
                {"text": "មាន", "start": 0.6836049107142856, "end": 0.8042410714285714, "score": null},
                {"text": "ទស្សនៈ", "start": 0.8042410714285714, "end": 1.1460435267857143, "score": null}
            ],
            "_billing": {"tokens_charged": "0", "no_charge": true, "free_requests_remaining": 4},
            "job_id": "28baea910dd440cc93fbf4b14375ef97",
            "status": "done"
        }"#;
        let job: Job = read(body).expect("reads");
        assert_eq!(job.status, "done");
        let heard = words(&job.segments);
        let texts: Vec<&str> = heard.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, ["កាពី", "ព្រែន", "នី", "មាន", "ទស្សនៈ"]);
        assert!((heard[2].end - 0.6836049107142856).abs() < 1e-9);
        let upload: Upload =
            read(r#"{"upload_id": "b8199ee6816c45499c33be8724e3c2c6", "max_part_bytes": 8388608}"#)
                .expect("reads");
        assert_eq!(upload.max_part_bytes, Some(8_388_608));
        assert!(!captions(&heard, Layout::default()).is_empty());
    }

    #[test]
    fn a_lines_words_share_its_time_by_their_letters() {
        let heard = words(&[
            Line {
                text: "សួស្តី បង".to_owned(),
                start: 1.0,
                end: 2.0,
            },
            Line {
                text: "   ".to_owned(),
                start: 2.0,
                end: 3.0,
            },
            Line {
                text: "ok".to_owned(),
                start: 4.0,
                end: 3.5,
            },
        ]);
        assert_eq!(heard.len(), 3);
        assert_eq!(heard[0].text, "សួស្តី");
        assert!((heard[0].start - 1.0).abs() < 1e-9);
        // Six letters of eight.
        assert!((heard[0].end - 1.75).abs() < 1e-9, "{}", heard[0].end);
        assert!((heard[1].end - 2.0).abs() < 1e-9);
        // A line that ends before it starts still ends after it starts.
        assert!(heard[2].end >= heard[2].start);
    }

    #[test]
    fn the_sound_goes_up_as_a_wav_file() {
        let bytes = wav16k(&[0.0, 1.0, -1.0, 2.0, f32::NAN]);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(bytes.len(), 44 + 10);
        assert_eq!(i16::from_le_bytes([bytes[46], bytes[47]]), 32767);
        assert_eq!(i16::from_le_bytes([bytes[48], bytes[49]]), -32767);
        assert_eq!(i16::from_le_bytes([bytes[50], bytes[51]]), 32767);
        assert_eq!(i16::from_le_bytes([bytes[52], bytes[53]]), 0);
    }

    #[test]
    fn only_a_failure_that_may_pass_is_asked_again() {
        let refused = |status| Failure::Refused {
            status,
            message: None,
        };
        assert!(passing(&Failure::Unreached("x".into())));
        assert!(passing(&refused(502)));
        assert!(passing(&refused(409)));
        assert!(passing(&refused(429)));
        assert!(!passing(&refused(400)));
        assert!(!passing(&Failure::SignedOut));
        assert!(!passing(&Failure::NoTokens));
    }

    #[test]
    fn an_id_cannot_walk_out_of_its_path() {
        assert_eq!(segment("../x/7"), "x7");
    }
}
