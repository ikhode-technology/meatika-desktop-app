// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Khmer captions against a stand-in API: the upload in parts, one part
//! sent again after a dropped answer, the job asked after, and its lines
//! laid into captions. A binary of its own, since it points `MEATIKA_API`
//! at the stand-in.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use meatika_host::AppDirs;
use meatika_host::account::Store;
use meatika_speech::khmer;

/// What the stand-in heard: each request's line and body.
type Heard = Arc<Mutex<Vec<(String, String)>>>;

/// A stand-in for the Khmer recogniser's API.
fn api(heard: Heard) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    std::thread::spawn(move || {
        let (mut polls, mut parts) = (0, 0);
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let (mut length, mut signed) = (0usize, false);
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
                    break;
                }
                let lower = header.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") && header.contains("Bearer good") {
                    signed = true;
                }
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let line = line.trim().to_owned();
            let text = String::from_utf8_lossy(&body).into_owned();
            heard.lock().unwrap().push((line.clone(), text));
            let ok = |body: &str| (200u16, body.to_owned());
            let (status, answer) = if !signed {
                (401, r#"{"detail":"Not authenticated"}"#.to_owned())
            } else if line.starts_with("POST /speech/khmer-meatika-asr/uploads ") {
                ok(r#"{"upload_id":"up1"}"#)
            } else if line.starts_with("PUT /speech/khmer-meatika-asr/uploads/up1/parts/") {
                // The first part's first try is lost at the proxy.
                parts += 1;
                if parts == 1 {
                    (502, "bad gateway".to_owned())
                } else {
                    ok(r#"{"ok":true}"#)
                }
            } else if line.starts_with("POST /speech/khmer-meatika-asr/jobs ") {
                ok(r#"{"job_id":"k1","status":"processing"}"#)
            } else if line.starts_with("GET /speech/khmer-meatika-asr/jobs/k1 ") {
                polls += 1;
                if polls < 2 {
                    ok(r#"{"job_id":"k1","status":"processing"}"#)
                } else {
                    ok(
                        r#"{"job_id":"k1","status":"done","segments":[{"text":"សួស្តី បងប្អូន","start":0.5,"end":2.0},{"text":"អរគុណ","start":3.0,"end":3.6}]}"#,
                    )
                }
            } else {
                (404, r#"{"detail":"Not found"}"#.to_owned())
            };
            let mut stream = reader.into_inner();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    base
}

#[test]
fn khmer_speech_goes_up_in_parts_and_comes_back_as_captions() {
    let heard: Heard = Arc::new(Mutex::new(Vec::new()));
    let base = api(Arc::clone(&heard));
    // SAFETY: this binary has one test, and nothing else reads the
    // environment while it is set.
    unsafe { std::env::set_var("MEATIKA_API", &base) };
    let root = std::env::temp_dir().join(format!("meatika-khmer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dirs = AppDirs::under(&root);
    let cancel = AtomicBool::new(false);
    // Ninety seconds of sound, 2.9 MB: two parts.
    let samples = vec![0.0f32; 16_000 * 90];

    // Signed out: refused before anything is sent.
    assert!(!khmer::available(&dirs));
    assert!(khmer::transcribe(&dirs, &samples, &cancel, &mut |_| {}).is_err());
    assert!(heard.lock().unwrap().is_empty());

    Store::system(&dirs).save("good").expect("kept");
    let captions = khmer::transcribe(&dirs, &samples, &cancel, &mut |_| {}).expect("heard");
    let all: String = captions
        .iter()
        .map(|caption| caption.text.as_str())
        .collect();
    assert!(all.contains("សួស្តី") && all.contains("អរគុណ"), "{all}");
    assert!(
        (captions[0].start - 0.5).abs() < 1e-6,
        "{}",
        captions[0].start
    );
    assert!(captions.last().unwrap().end <= 3.6 + 1e-6);

    let heard = heard.lock().unwrap();
    let puts: Vec<&str> = heard
        .iter()
        .map(|(line, _)| line.as_str())
        .filter(|line| line.starts_with("PUT "))
        .collect();
    // Two parts, the first sent twice.
    assert_eq!(puts.len(), 3, "{puts:?}");
    assert!(puts[0].contains("/parts/0 ") && puts[1].contains("/parts/0 "));
    assert!(puts[2].contains("/parts/1 "));
    let (_, job) = heard
        .iter()
        .find(|(line, _)| line.starts_with("POST /speech/khmer-meatika-asr/jobs "))
        .expect("a job");
    assert!(
        job.contains("up1") && job.contains("name=\"total_parts\""),
        "{job}"
    );
    drop(heard);
    let _ = std::fs::remove_dir_all(&root);
}
