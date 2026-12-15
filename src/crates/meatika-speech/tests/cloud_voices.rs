// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! The account's voices against a stand-in API: the list, a read that
//! waits in the queue, its download, and a sign-in the API no longer takes.
//! A binary of its own, since it points `MEATIKA_API` at the stand-in.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use meatika_host::AppDirs;
use meatika_host::account::Store;
use meatika_speech::cloud;

/// One second of silence as a 16 kHz mono WAV.
fn wav() -> Vec<u8> {
    let samples = 16_000u32;
    let data = samples * 2;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    out.resize(out.len() + data as usize, 0);
    out
}

/// A stand-in API that answers by the request line, and keeps the lines
/// and the bearer each came with.
fn api(seen: Arc<Mutex<Vec<(String, Option<String>, String)>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    std::thread::spawn(move || {
        let mut polls = 0;
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let (mut length, mut bearer) = (0usize, None);
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
                    break;
                }
                let lower = header.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") {
                    bearer = header.split_once(':').map(|(_, v)| v.trim().to_owned());
                }
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let line = line.trim().to_owned();
            seen.lock().unwrap().push((
                line.clone(),
                bearer.clone(),
                String::from_utf8_lossy(&body).into_owned(),
            ));
            let (status, kind, answer): (u16, &str, Vec<u8>) = if bearer.as_deref()
                != Some("Bearer good")
            {
                (
                    401,
                    "application/json",
                    br#"{"detail":"Not authenticated"}"#.to_vec(),
                )
            } else if line.starts_with("GET /tts/voices ") {
                (
                        200,
                        "application/json",
                        br#"{"total":2,"items":[{"id":"km-dara","source":"built_in","name":"Dara"},{"id":"u-1","source":"user","name":"Mine"}]}"#.to_vec(),
                    )
            } else if line.starts_with("POST /tts/proxy ") {
                (
                    200,
                    "application/json",
                    br#"{"job_id":"j1","status":"queued","position":1}"#.to_vec(),
                )
            } else if line.starts_with("GET /tts/jobs/j1 ") {
                polls += 1;
                let answer = if polls < 2 {
                    r#"{"job_id":"j1","status":"processing"}"#
                } else {
                    r#"{"job_id":"j1","status":"completed","download_url":"/tts/jobs/j1/download"}"#
                };
                (200, "application/json", answer.as_bytes().to_vec())
            } else if line.starts_with("GET /tts/jobs/j1/download ") {
                (200, "audio/wav", wav())
            } else {
                (
                    404,
                    "application/json",
                    br#"{"detail":"Not found"}"#.to_vec(),
                )
            };
            let mut stream = reader.into_inner();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            );
            let _ = stream.write_all(&answer);
        }
    });
    base
}

#[test]
fn the_accounts_voices_are_listed_read_and_let_go() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = api(Arc::clone(&seen));
    // SAFETY: this binary has one test, and nothing else reads the
    // environment while it is set.
    unsafe { std::env::set_var("MEATIKA_API", &base) };

    let root = std::env::temp_dir().join(format!("meatika-cloud-voices-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dirs = AppDirs::under(&root);
    let store = Store::system(&dirs);

    // Signed out: nothing to list, and nothing asked.
    assert!(!cloud::available(&dirs));
    assert!(cloud::refresh(&dirs).is_err());
    assert!(cloud::voices(&dirs).is_empty());
    assert!(seen.lock().unwrap().is_empty());

    // Signed in: the account's voices, numbered for the picker.
    store.save("good").expect("kept");
    assert_eq!(cloud::refresh(&dirs), Ok(2));
    let voices = cloud::voices(&dirs);
    assert_eq!(voices[0].name, "Dara");
    assert_eq!(voices[0].number, cloud::number("km-dara"));
    assert!(voices[1].custom);

    // A read: queued, processing, done, downloaded as the WAV it is.
    let out = root.join("project-audio");
    std::fs::create_dir_all(&out).unwrap();
    let mut stages = Vec::new();
    let (file, seconds) = cloud::speak(
        &dirs,
        cloud::number("km-dara"),
        "សួស្តី Meatika",
        &out.join("speech-meatika-1"),
        &AtomicBool::new(false),
        &mut |stage| stages.push(stage),
    )
    .expect("read");
    assert_eq!(file.extension().and_then(|e| e.to_str()), Some("wav"));
    assert!((seconds - 1.0).abs() < 0.05, "{seconds}");
    assert!(!stages.is_empty());
    {
        let seen = seen.lock().unwrap();
        let read = seen
            .iter()
            .find(|(line, _, _)| line.starts_with("POST /tts/proxy "))
            .expect("a read");
        assert!(read.2.contains("voice_model=km-dara"), "{}", read.2);
        assert!(read.2.contains("text=%E1%9E%9F"), "{}", read.2);
    }

    // A voice the account no longer has is refused before anything is sent.
    assert!(
        cloud::speak(
            &dirs,
            cloud::number("gone"),
            "x",
            &out.join("speech-meatika-2"),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .is_err()
    );

    // A sign-in the API no longer takes lets the voices go.
    store.save("stale").expect("kept");
    assert!(cloud::refresh(&dirs).is_err());
    assert!(cloud::voices(&dirs).is_empty());

    let _ = std::fs::remove_dir_all(&root);
}
