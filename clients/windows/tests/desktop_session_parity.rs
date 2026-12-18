//! Parity and live-wire tests for `brain::BrainSpawnOptions` / `ensure_with_options`
//! and `desktop_session::DesktopSession`.
//!
//! Includes:
//! - Deterministic loopback RFC 6455 WebSocket brain tests (OS-neutral, offline):
//!   non-blocking connect & `wake_ui`, owner-proof enforcement, `Ask` ->
//!   `TaskUpdated` / `StepRecorded` / `ClockReported` / `BuddyFlyTo`,
//!   `ConfirmRequested` -> `ConfirmReply` -> `ConfirmCleared`,
//!   `AudioChunk` / `AudioEnd`, `DrawEvent` / `InkDrawn`, `LiveStart` / `LiveStop`
//!   / `VoiceOutPcm`, `AnswerInsert`, `StopAll`, and clean `Shutdown` / `Drop`.
//! - `BrainSpawnOptions` tests: `--provider`/`--decider`/`--stt`, child-only
//!   `env_keys`, redacted `Debug`, log-file tee with secret scrubbing, and
//!   `discover_python_for_gui`.
//! - Live real-brain tests against `clients/scripts/fake_brain.py` and
//!   `ensure_with_options` when `FREEFALL_PYTHON` is set.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::owner::{self, Role};
use freefall_client_core::protocol::{DrawEvent, Mode, Point, Speaker, encode, ev};
use freefall_client_core::safety::PointerTolerance;
use freefall_client_core::serde_json::{self, Value, json};
use freefall_windows::brain::{self, BrainSpawnOptions};
use freefall_windows::desktop_session::{
    DesktopSession, SessionCaptureScope, SessionCommand, SessionConnectConfig, SessionUiEvent, to_clock_report_input,
    to_task_update_input,
};

// ------------------------------------------------------------------ Tiny RFC 6455 test server

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

struct MockWs {
    stream: TcpStream,
}

impl MockWs {
    fn accept(mut stream: TcpStream) -> Self {
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut req = Vec::new();
        let mut byte = [0u8; 1];
        while !req.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            req.push(byte[0]);
        }
        let headers = String::from_utf8_lossy(&req);
        let key = headers
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("Sec-WebSocket-Key")
                    .then(|| v.trim().to_string())
            })
            .expect("missing Sec-WebSocket-Key");
        let accept = base64_encode(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(resp.as_bytes()).unwrap();
        stream.flush().unwrap();
        Self { stream }
    }

    fn read_frame(&mut self) -> Option<WsFrame> {
        let mut head = [0u8; 2];
        if self.stream.read_exact(&mut head).is_err() {
            return None;
        }
        let opcode = head[0] & 0x0F;
        let masked = (head[1] & 0x80) != 0;
        let len_code = (head[1] & 0x7F) as u64;
        let len = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                self.stream.read_exact(&mut ext).ok()?;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                self.stream.read_exact(&mut ext).ok()?;
                u64::from_be_bytes(ext) as usize
            }
            _ => unreachable!(),
        };
        let mut mask = [0u8; 4];
        if masked {
            self.stream.read_exact(&mut mask).ok()?;
        }
        let mut payload = vec![0u8; len];
        if len > 0 {
            self.stream.read_exact(&mut payload).ok()?;
        }
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        match opcode {
            0x1 => Some(WsFrame::Text(String::from_utf8_lossy(&payload).into_owned())),
            0x2 => Some(WsFrame::Binary(payload)),
            0x8 => Some(WsFrame::Close),
            0x9 => {
                // Ping -> Pong
                let _ = self.send_raw(0xA, &payload);
                self.read_frame()
            }
            _ => self.read_frame(),
        }
    }

    fn send_raw(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 10);
        frame.push(0x80 | opcode);
        if payload.len() < 126 {
            frame.push(payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        self.stream.write_all(&frame)?;
        self.stream.flush()
    }

    fn send_text(&mut self, text: &str) {
        let _ = self.send_raw(0x1, text.as_bytes());
    }

    fn send_binary(&mut self, bytes: &[u8]) {
        let _ = self.send_raw(0x2, bytes);
    }

    fn send_event(&mut self, kind: &str, session: &str, seq: u64, data: Value) {
        let text = encode(kind, Some(session), seq as f64 * 0.01, seq, &data);
        self.send_text(&text);
    }
}

fn spawn_mock_brain<F>(handler: F) -> (String, std::thread::JoinHandle<()>)
where
    F: FnOnce(MockWs) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("ws://{addr}/v1/session");
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let ws = MockWs::accept(stream);
        handler(ws);
    });
    (url, handle)
}

fn wait_for_event<F>(session: &DesktopSession, timeout: Duration, mut pred: F) -> SessionUiEvent
where
    F: FnMut(&SessionUiEvent) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Some(ev) = session.recv_timeout(left.min(Duration::from_millis(50))) {
            if pred(&ev) {
                return ev;
            }
            seen.push(ev);
        }
    }
    panic!("timed out waiting for expected SessionUiEvent; saw: {seen:#?}");
}

fn offline_config(url: String, owner_token: Option<String>) -> SessionConnectConfig {
    SessionConnectConfig {
        brain_url: url,
        auto_start_brain: false,
        mode: Mode::DryRun,
        use_fake_backends: true,
        owner_token,
        connect_timeout: Duration::from_secs(5),
        ..SessionConnectConfig::default()
    }
}

// ------------------------------------------------------------------ Tests

#[test]
fn non_blocking_connect_and_owner_proof_verification() {
    let token = "b".repeat(64);
    let expected_token = token.clone();
    let (url, server) = spawn_mock_brain(move |mut ws| {
        // Expect session.create with owner_nonce + owner_proof.
        let WsFrame::Text(raw) = ws.read_frame().unwrap() else {
            panic!("expected session.create text");
        };
        let env: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(env["type"], ev::SESSION_CREATE);
        let nonce = env["data"]["owner_nonce"].as_str().unwrap();
        let app_proof = env["data"]["owner_proof"].as_str().unwrap();
        assert!(owner::matches(
            app_proof,
            &owner::proof(&expected_token, Role::App, nonce)
        ));
        let brain_proof = owner::proof(&expected_token, Role::Brain, nonce);
        ws.send_event(
            ev::SESSION_CREATED,
            "s-verified",
            1,
            json!({
                "session": "s-verified",
                "brain": "mock-brain/0.1",
                "provider": "fake:demo",
                "decider": "fake",
                "stt": "fake:search",
                "owner_proof": brain_proof,
            }),
        );
        // Keep open until client disconnects.
        while let Some(frame) = ws.read_frame() {
            if matches!(frame, WsFrame::Close) {
                break;
            }
        }
    });

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let t0 = Instant::now();
    let mut session = DesktopSession::spawn(move || {
        wakes_cb.fetch_add(1, Ordering::SeqCst);
    });
    session
        .send(SessionCommand::Connect(offline_config(url, Some(token))))
        .unwrap();
    assert!(
        t0.elapsed() < Duration::from_millis(200),
        "spawn + Connect must never block the UI thread"
    );

    let first = wait_for_event(&session, Duration::from_secs(5), |e| {
        matches!(e, SessionUiEvent::Connecting)
    });
    assert_eq!(first, SessionUiEvent::Connecting);

    let connected = wait_for_event(&session, Duration::from_secs(5), |e| {
        matches!(e, SessionUiEvent::Connected { .. })
    });
    match connected {
        SessionUiEvent::Connected {
            session_id,
            recipients,
            verified,
        } => {
            assert_eq!(session_id, "s-verified");
            assert!(recipients.is_empty(), "fake/local provider has no external recipients");
            assert!(verified, "matching HMAC owner_proof must verify the brain");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    session.shutdown();
    server.join().unwrap();
    assert!(
        wakes.load(Ordering::SeqCst) >= 2,
        "wake_ui must fire for every emitted event"
    );
}

#[test]
fn wrong_owner_proof_is_rejected_without_sending_frames() {
    let token = "c".repeat(64);
    let (url, server) = spawn_mock_brain(move |mut ws| {
        let WsFrame::Text(raw) = ws.read_frame().unwrap() else {
            panic!("expected session.create");
        };
        let env: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(env["type"], ev::SESSION_CREATE);
        ws.send_event(
            ev::SESSION_CREATED,
            "s-impostor",
            1,
            json!({
                "session": "s-impostor",
                "brain": "impostor/0.1",
                "owner_proof": "0".repeat(64),
            }),
        );
        // Client must immediately close without sending any frames.
        while let Some(frame) = ws.read_frame() {
            match frame {
                WsFrame::Binary(_) => panic!("client must never send screen frames to unverified brain"),
                WsFrame::Close => break,
                WsFrame::Text(_) => {}
            }
        }
    });

    let mut session = DesktopSession::spawn(|| {});
    session
        .send(SessionCommand::Connect(offline_config(url, Some(token))))
        .unwrap();

    let ev = wait_for_event(&session, Duration::from_secs(5), |e| {
        matches!(e, SessionUiEvent::Unreachable { .. })
    });
    match ev {
        SessionUiEvent::Unreachable { error } => {
            assert!(error.contains("brain not verified"), "{error}");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    session.shutdown();
    server.join().unwrap();
}

#[test]
fn ask_confirm_audio_live_draw_and_stop_all_full_round_trip() {
    let (url, server) = spawn_mock_brain(move |mut ws| {
        let mut seq = 1u64;
        let mut last_frame_seq = 1u32;
        let mut saw_audio_chunk = false;
        let mut saw_audio_end = false;
        let mut saw_confirm_reply = false;
        let mut saw_draw_event = false;
        let mut saw_answer_insert = false;
        let mut saw_live_start = false;
        let mut saw_live_stop = false;
        let mut saw_stop_nack = false;

        while let Some(frame) = ws.read_frame() {
            match frame {
                WsFrame::Binary(bytes) => {
                    let (kind, _ts, fseq, _payload) = media::decode(&bytes).unwrap();
                    match kind {
                        MediaKind::ScreenFrame => last_frame_seq = fseq,
                        MediaKind::AudioIn => saw_audio_chunk = true,
                        MediaKind::VoiceOut => {}
                    }
                }
                WsFrame::Text(raw) => {
                    let env: Value = serde_json::from_str(&raw).unwrap();
                    match env["type"].as_str().unwrap_or("") {
                        ev::SESSION_CREATE => {
                            seq += 1;
                            ws.send_event(
                                ev::SESSION_CREATED,
                                "s-roundtrip",
                                seq,
                                json!({
                                    "session": "s-roundtrip",
                                    "brain": "mock/0.1",
                                    "provider": "fake:demo",
                                }),
                            );
                        }
                        ev::INPUT_TEXT_APPEND => {
                            let title = env["data"]["text"].as_str().unwrap().to_string();
                            seq += 1;
                            ws.send_event(
                                ev::TASK_UPDATED,
                                "s-roundtrip",
                                seq,
                                json!({
                                    "task_id": 1,
                                    "state": "active",
                                    "title": title,
                                    "origin": "user",
                                }),
                            );
                            seq += 1;
                            ws.send_event(
                                ev::SAFETY_STARTED,
                                "s-roundtrip",
                                seq,
                                json!({
                                    "cmd_id": "c1",
                                    "target": { "x": 320.0, "y": 240.0, "display": 1 },
                                    "frame_seq": last_frame_seq,
                                }),
                            );
                            seq += 1;
                            ws.send_event(
                                ev::CONFIRM_REQUEST,
                                "s-roundtrip",
                                seq,
                                json!({
                                    "confirm_id": "cf-1",
                                    "cmd_id": "c1",
                                    "summary": "Click Submit button",
                                    "countdown_s": 5.0,
                                }),
                            );
                        }
                        ev::CONFIRM_REPLY => {
                            assert_eq!(env["data"]["confirm_id"], "cf-1");
                            assert_eq!(env["data"]["approved"], true);
                            saw_confirm_reply = true;
                            seq += 1;
                            ws.send_event(
                                ev::COMMANDS,
                                "s-roundtrip",
                                seq,
                                json!({
                                    "frame_seq": last_frame_seq,
                                    "cmds": [{
                                        "cmd_id": "c1",
                                        "line": "click 10 10",
                                        "mode": "dry-run",
                                    }],
                                }),
                            );
                        }
                        ev::COMMAND_RESULTS => {
                            if env["data"]["results"][0]["cmd_id"] == "c1" {
                                seq += 1;
                                ws.send_event(
                                    ev::CLOCK_REPORT,
                                    "s-roundtrip",
                                    seq,
                                    json!({
                                        "cmd_id": "c1",
                                        "obs": 12.0,
                                        "net": 8.0,
                                        "inf": 95.0,
                                        "disp": 4.0,
                                        "app": 6.0,
                                        "fb": 15.0,
                                    }),
                                );
                                seq += 1;
                                ws.send_event(
                                    ev::INK_DRAW,
                                    "s-roundtrip",
                                    seq,
                                    json!({
                                        "shape": "circle",
                                        "params": { "x": 100, "y": 100, "r": 24 },
                                    }),
                                );
                                seq += 1;
                                ws.send_event(
                                    ev::SAY,
                                    "s-roundtrip",
                                    seq,
                                    json!({ "text": "Planned click on Submit." }),
                                );
                                seq += 1;
                                ws.send_event(
                                    ev::TASK_UPDATED,
                                    "s-roundtrip",
                                    seq,
                                    json!({
                                        "task_id": 1,
                                        "state": "done",
                                        "title": "click submit",
                                        "origin": "user",
                                    }),
                                );
                            }
                        }
                        ev::INPUT_AUDIO_END => {
                            assert_eq!(env["data"]["pointer"]["x"], 400.0);
                            assert_eq!(env["data"]["pointer"]["y"], 250.0);
                            saw_audio_end = true;
                            seq += 1;
                            ws.send_event(
                                ev::LABEL_UPDATED,
                                "s-roundtrip",
                                seq,
                                json!({ "label": "Thinking", "detail": "Transcribing" }),
                            );
                        }
                        ev::DRAW_EVENT => {
                            saw_draw_event = true;
                        }
                        ev::ANSWER_INSERT => {
                            assert_eq!(env["data"]["text"], "Hello world");
                            saw_answer_insert = true;
                        }
                        ev::LIVE_START => {
                            saw_live_start = true;
                            seq += 1;
                            ws.send_event(
                                ev::LIVE_STATE,
                                "s-roundtrip",
                                seq,
                                json!({ "on": true, "provider": "gemini-live:gemini-live-1", "fps": 2.0 }),
                            );
                            seq += 1;
                            ws.send_event(
                                ev::LIVE_TRANSCRIPT,
                                "s-roundtrip",
                                seq,
                                json!({ "role": "agent", "text": "Listening live", "final": true }),
                            );
                            ws.send_binary(&media::encode(MediaKind::VoiceOut, 1.25, 7, &[1, 2, 3, 4]));
                        }
                        ev::LIVE_STOP => {
                            saw_live_stop = true;
                            seq += 1;
                            ws.send_event(ev::LIVE_STATE, "s-roundtrip", seq, json!({ "on": false }));
                        }
                        ev::INPUT_NACK => {
                            assert_eq!(env["data"]["scope"], "escape");
                            saw_stop_nack = true;
                            break;
                        }
                        _ => {}
                    }
                }
                WsFrame::Close => break,
            }
        }

        assert!(saw_confirm_reply, "server must receive confirm.reply");
        assert!(saw_audio_chunk, "server must receive binary AudioIn chunk");
        assert!(saw_audio_end, "server must receive input.audio.end");
        assert!(saw_draw_event, "server must receive draw.event");
        assert!(saw_answer_insert, "server must receive answer.insert");
        assert!(saw_live_start, "server must receive live.start");
        assert!(saw_live_stop, "server must receive live.stop");
        assert!(saw_stop_nack, "server must receive escape input.nack on StopAll");
    });

    let mut session = DesktopSession::spawn(|| {});
    session
        .send(SessionCommand::Connect(offline_config(url, None)))
        .unwrap();
    wait_for_event(&session, Duration::from_secs(5), |e| {
        matches!(e, SessionUiEvent::Connected { .. })
    });

    // Live pointer tolerance update should not disconnect.
    session
        .send(SessionCommand::UpdatePointerTolerance(PointerTolerance::Assistive))
        .unwrap();

    // 1. Ask -> TaskUpdated(active) + BuddyFlyTo + ConfirmRequested
    session
        .send(SessionCommand::Ask {
            text: "click submit".to_string(),
            replay: false,
        })
        .unwrap();

    let confirm_ev = wait_for_event(&session, Duration::from_secs(5), |e| {
        matches!(e, SessionUiEvent::ConfirmRequested { .. })
    });
    match confirm_ev {
        SessionUiEvent::ConfirmRequested { id, summary, wait_secs } => {
            assert_eq!(id, "cf-1");
            assert_eq!(summary, "Click Submit button");
            assert!((wait_secs - 5.0).abs() < 0.01);
        }
        other => panic!("unexpected: {other:?}"),
    }

    // 2. ConfirmReply -> ConfirmCleared + StepRecorded + ClockReported + InkDrawn + SpokenReply + AnswerText + TaskUpdated(done)
    session
        .send(SessionCommand::ConfirmReply {
            id: "cf-1".to_string(),
            approved: true,
        })
        .unwrap();

    let mut saw_step = false;
    let mut saw_clock = false;
    let mut saw_ink = false;
    let mut saw_spoken = false;
    let mut saw_answer = false;
    let mut saw_done = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(saw_step && saw_clock && saw_ink && saw_spoken && saw_answer && saw_done) {
        assert!(Instant::now() < deadline, "timed out waiting for ask completion events");
        if let Some(ev) = session.recv_timeout(Duration::from_millis(50)) {
            match ev {
                SessionUiEvent::StepRecorded {
                    cmd_id,
                    line,
                    ok,
                    via,
                    waited_ms,
                    ..
                } => {
                    assert_eq!(cmd_id, "c1");
                    assert_eq!(line, "click 10 10");
                    assert!(ok);
                    assert_eq!(via, "dry-run");
                    assert!(waited_ms.is_some());
                    saw_step = true;
                }
                SessionUiEvent::ClockReported(r) => {
                    let input = to_clock_report_input(&r);
                    assert_eq!(input.cmd_id, "c1");
                    assert_eq!(input.obs, Some(12.0));
                    assert_eq!(input.fb, Some(15.0));
                    saw_clock = true;
                }
                SessionUiEvent::InkDrawn(_) => saw_ink = true,
                SessionUiEvent::SpokenReply { text } if text.contains("Submit") => saw_spoken = true,
                SessionUiEvent::AnswerText { text, is_problem } if !is_problem && text.contains("Submit") => {
                    saw_answer = true;
                }
                SessionUiEvent::TaskUpdated(t) if t.state == "done" => {
                    let input = to_task_update_input(&t);
                    assert_eq!(input.task_id, "1");
                    assert_eq!(input.state, "done");
                    saw_done = true;
                }
                _ => {}
            }
        }
    }

    // 3. AudioChunk + AudioEnd -> LabelChanged("Thinking")
    session.send(SessionCommand::AudioChunk(vec![0u8; 960])).unwrap();
    session
        .send(SessionCommand::AudioEnd {
            pointer: Some(Point { x: 400.2, y: 249.8 }),
        })
        .unwrap();
    wait_for_event(
        &session,
        Duration::from_secs(5),
        |e| matches!(e, SessionUiEvent::LabelChanged { label, .. } if label == "Thinking"),
    );

    // 4. DrawEvent + AnswerInsert
    session
        .send(SessionCommand::DrawEvent(DrawEvent::cleared(true)))
        .unwrap();
    session
        .send(SessionCommand::AnswerInsert {
            text: "Hello\n\tworld".to_string(),
        })
        .unwrap();

    // 5. LiveStart -> LiveStateChanged(on) + LiveTranscript + VoiceOutPcm -> LiveStop
    session
        .send(SessionCommand::LiveStart {
            provider: Some("gemini-live:gemini-live-1".to_string()),
            speak: Some(true),
        })
        .unwrap();
    let mut saw_live_on = false;
    let mut saw_transcript = false;
    let mut saw_voice_out = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(saw_live_on && saw_transcript && saw_voice_out) {
        assert!(Instant::now() < deadline, "timed out waiting for live events");
        if let Some(ev) = session.recv_timeout(Duration::from_millis(50)) {
            match ev {
                SessionUiEvent::LiveStateChanged(s) if s.on => saw_live_on = true,
                SessionUiEvent::LiveTranscript(t) if t.role == Speaker::Agent && t.text == "Listening live" => {
                    saw_transcript = true;
                }
                SessionUiEvent::VoiceOutPcm { seq, pcm16le, .. } if seq == 7 && pcm16le == [1, 2, 3, 4] => {
                    saw_voice_out = true;
                }
                _ => {}
            }
        }
    }
    session.send(SessionCommand::LiveStop).unwrap();
    wait_for_event(
        &session,
        Duration::from_secs(5),
        |e| matches!(e, SessionUiEvent::LiveStateChanged(s) if !s.on),
    );

    // 6. StopAll -> StoppedByUser + escape input.nack on wire
    session.send(SessionCommand::StopAll).unwrap();
    wait_for_event(&session, Duration::from_secs(5), |e| {
        matches!(e, SessionUiEvent::StoppedByUser)
    });

    session.shutdown();
    server.join().unwrap();
}

#[test]
fn brain_spawn_options_redacts_debug_sets_flags_and_scrubs_log_file() {
    let secret = format!("{}{}", "sk-", "fixturesecret9876543210");
    let token = "d".repeat(64);
    let mut env_keys = BTreeMap::new();
    env_keys.insert("OPENAI_API_KEY".to_string(), secret.clone());

    let log_dir = std::env::temp_dir().join(format!("freefall-brain-log-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&log_dir);
    let log_file = log_dir.join("brain.log");

    let opts = BrainSpawnOptions {
        hide_console_window: true,
        provider: Some("fake:demo".to_string()),
        decider: Some("fake".to_string()),
        stt: Some("fake:search".to_string()),
        env_keys,
        log_file: Some(log_file.clone()),
        python_override: None,
    };

    // Debug output must NEVER contain the secret value.
    let dbg = format!("{opts:?}");
    assert!(!dbg.contains(&secret), "BrainSpawnOptions Debug leaked secret: {dbg}");
    assert!(dbg.contains("OPENAI_API_KEY"), "key name should appear in Debug: {dbg}");

    let addr: SocketAddr = "127.0.0.1:8798".parse().unwrap();
    let cmd = brain::command_with_options(Path::new("python.exe"), addr, &token, &opts);
    let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    assert!(args.windows(2).any(|w| w == ["--provider", "fake:demo"]), "{args:?}");
    assert!(args.windows(2).any(|w| w == ["--decider", "fake"]), "{args:?}");
    assert!(args.windows(2).any(|w| w == ["--stt", "fake:search"]), "{args:?}");
    let envs: Vec<(String, Option<String>)> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|val| val.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert!(envs.contains(&("OPENAI_API_KEY".to_string(), Some(secret.clone()))));
    assert!(envs.contains(&("FREEFALL_APP_KEYS".to_string(), Some("OPENAI_API_KEY".to_string()))));
    assert!(envs.contains(&("FREEFALL_OWNER_TOKEN".to_string(), Some(token.clone()))));

    // Verify sanitize_log_line scrubs both injected secrets and owner tokens.
    let scrubbed = brain::sanitize_log_line(
        &format!("Authorization: Bearer {secret} token={token}"),
        &[secret.as_str(), token.as_str()],
    );
    assert!(!scrubbed.contains(&secret), "{scrubbed}");
    assert!(!scrubbed.contains(&token), "{scrubbed}");
    assert!(scrubbed.contains("[redacted]"), "{scrubbed}");

    // On Unix, also exercise real child stdout/stderr teeing + secret scrubbing + clean drop.
    #[cfg(unix)]
    {
        let free_addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let script = format!(
            "echo 'note: starting with key {secret} and token {token}'; \
             echo 'stderr bearer: Bearer {secret}' >&2; \
             exec python3 -c 'import socket, sys; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); \
             s.bind((\"127.0.0.1\", {})); s.listen(); sys.stdin.read()'",
            free_addr.port()
        );
        let mut child_cmd = Command::new("sh");
        child_cmd.args(["-c", &script]);
        let started = brain::StartedBrain::start_with_logging(
            child_cmd,
            free_addr,
            Duration::from_secs(15),
            Some(&log_file),
            vec![secret.clone(), token.clone()],
        )
        .unwrap();
        drop(started);
        assert!(!brain::listening(free_addr), "managed brain must stop cleanly on drop");

        let log_body = std::fs::read_to_string(&log_file).unwrap();
        assert!(log_body.contains("note: starting with key"), "{log_body}");
        assert!(log_body.contains("[redacted]"), "{log_body}");
        assert!(!log_body.contains(&secret), "secret leaked to brain.log: {log_body}");
        assert!(
            !log_body.contains(&token),
            "owner token leaked to brain.log: {log_body}"
        );
    }

    let _ = std::fs::remove_dir_all(&log_dir);
}

// ------------------------------------------------------------------ Live fake_brain.py parity tests

struct FakeBrainProc(Child);

impl Drop for FakeBrainProc {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_fake_brain_py(owner_token: Option<&str>) -> Option<(FakeBrainProc, String)> {
    let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
        eprintln!("skipped: set FREEFALL_PYTHON to a Python with the brain installed");
        return None;
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let data = root
        .join(".scratch")
        .join(format!("fake-brain-desktop-session-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    let mut cmd = Command::new(python);
    cmd.arg(root.join("clients").join("scripts").join("fake_brain.py"))
        .arg("--data-dir")
        .arg(&data)
        .current_dir(&root)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(tok) = owner_token {
        cmd.env(owner::TOKEN_ENV, tok);
    } else {
        cmd.env_remove(owner::TOKEN_ENV);
    }
    let mut child = cmd.spawn().expect("start fake_brain.py");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap_or_else(|| panic!("fake_brain.py said {line:?}"))
        .to_string();
    Some((FakeBrainProc(child), format!("ws://127.0.0.1:{port}/v1/session")))
}

#[test]
fn live_fake_brain_py_ask_audio_stop_and_shutdown() {
    let token = "e".repeat(64);
    let Some((_brain, url)) = spawn_fake_brain_py(Some(&token)) else {
        return;
    };

    let mut session = DesktopSession::spawn(|| {});
    let mut cfg = offline_config(url, Some(token));
    cfg.capture_scope = SessionCaptureScope::FullScreen { display: 1 };
    session.send(SessionCommand::Connect(cfg)).unwrap();

    let connected = wait_for_event(&session, Duration::from_secs(10), |e| {
        matches!(e, SessionUiEvent::Connected { .. })
    });
    match connected {
        SessionUiEvent::Connected { verified, .. } => {
            assert!(verified, "fake_brain.py with FREEFALL_OWNER_TOKEN must verify");
        }
        other => panic!("unexpected: {other:?}"),
    }

    // Instant command handled end-to-end by the real Python brain in dry-run.
    session
        .send(SessionCommand::Ask {
            text: "scroll down".to_string(),
            replay: false,
        })
        .unwrap();

    let mut saw_task = false;
    let mut saw_step = false;
    let mut saw_clock = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !(saw_task && saw_step && saw_clock) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for fake_brain.py events (task={saw_task}, step={saw_step}, clock={saw_clock})"
        );
        if let Some(ev) = session.recv_timeout(Duration::from_millis(50)) {
            match ev {
                SessionUiEvent::TaskUpdated(t) if t.state == "done" => saw_task = true,
                SessionUiEvent::StepRecorded { ok, via, .. } if ok && via == "dry-run" => saw_step = true,
                SessionUiEvent::ClockReported(_) => saw_clock = true,
                SessionUiEvent::Unreachable { error } => panic!("unexpected unreachable: {error}"),
                _ => {}
            }
        }
    }

    // Exercise push-to-talk audio path with non-silent 24 kHz PCM16LE tone
    // (all-zero silence is intentionally ignored by the brain's speech gate).
    let mut pcm = Vec::with_capacity(9600);
    for i in 0..4800usize {
        let sample: i16 = if (i / 27) % 2 == 0 { 8000 } else { -8000 };
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    session.send(SessionCommand::AudioChunk(pcm)).unwrap();
    session.send(SessionCommand::AudioEnd { pointer: None }).unwrap();
    wait_for_event(&session, Duration::from_secs(15), |e| {
        matches!(e, SessionUiEvent::TaskUpdated(_))
    });

    // Exercise StopAll and clean Shutdown.
    session.send(SessionCommand::StopAll).unwrap();
    wait_for_event(&session, Duration::from_secs(5), |e| {
        matches!(e, SessionUiEvent::StoppedByUser)
    });

    session.shutdown();
}

#[test]
fn auto_start_managed_brain_with_options_and_clean_teardown() {
    let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
        eprintln!("skipped: set FREEFALL_PYTHON to a Python with the brain installed");
        return;
    };

    // On Windows, verify Rust's `create_private_dir` & `tighten_windows_private_dir`
    // wipe even explicit non-owner ACEs (Everyone) and satisfy Python `_win32.ensure_private_dir`.
    #[cfg(windows)]
    {
        use freefall_windows::state::json;
        let probe_dir = std::env::temp_dir().join(format!("freefall-acl-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&probe_dir);
        json::create_private_dir(&probe_dir).expect("create_private_dir must succeed on Windows");
        let poison = Command::new(&python)
            .args([
                "-I",
                "-c",
                "import pathlib, sys; from freefall import _win32; _win32.grant_sid_access(pathlib.Path(sys.argv[1]), _win32.SID_EVERYONE, _win32.FILE_ALL_ACCESS)",
            ])
            .arg(&probe_dir)
            .output()
            .expect("spawn python to add explicit Everyone ACE");
        assert!(poison.status.success(), "grant_sid_access failed");
        json::tighten_windows_private_dir(&probe_dir)
            .expect("tighten_windows_private_dir must wipe explicit Everyone ACE");
        let check = Command::new(&python)
            .args([
                "-I",
                "-c",
                "import pathlib, sys; from freefall import _win32; _win32.ensure_private_dir(pathlib.Path(sys.argv[1]), tighten_readonly=True)",
            ])
            .arg(&probe_dir)
            .output()
            .expect("spawn python for _win32.ensure_private_dir check");
        let _ = std::fs::remove_dir_all(&probe_dir);
        assert!(
            check.status.success(),
            "Rust tighten_windows_private_dir must satisfy Python _win32.ensure_private_dir: {}",
            String::from_utf8_lossy(&check.stderr)
        );

        let user_ff = json::default_user_freefall_dir();
        if user_ff.is_dir() {
            json::tighten_windows_private_dir(&user_ff).expect("tighten_windows_private_dir on existing ~/.freefall");
        }
    }

    let free_addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let url = format!("ws://{free_addr}/v1/session");

    let log_dir = std::env::temp_dir().join(format!("freefall-managed-brain-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&log_dir);
    let log_file = log_dir.join("brain.log");
    let secret = format!("{}{}", "sk-", "managedbrainsecret012345");
    let mut env_keys = BTreeMap::new();
    env_keys.insert("OPENAI_API_KEY".to_string(), secret.clone());

    let cfg = SessionConnectConfig {
        brain_url: url,
        auto_start_brain: true,
        spawn_options: BrainSpawnOptions {
            hide_console_window: true,
            provider: Some("fake:demo".to_string()),
            decider: Some("fake".to_string()),
            stt: Some("fake:search".to_string()),
            env_keys,
            log_file: Some(log_file.clone()),
            python_override: Some(PathBuf::from(python)),
        },
        mode: Mode::DryRun,
        use_fake_backends: true,
        brain_start_wait: Duration::from_secs(30),
        connect_timeout: Duration::from_secs(10),
        ..SessionConnectConfig::default()
    };

    let t0 = Instant::now();
    let mut session = DesktopSession::spawn(|| {});
    session.send(SessionCommand::Connect(cfg)).unwrap();
    assert!(
        t0.elapsed() < Duration::from_millis(200),
        "auto-starting Python brain must run on the background thread, not block UI"
    );

    let connected = wait_for_event(&session, Duration::from_secs(35), |e| {
        matches!(e, SessionUiEvent::Connected { .. } | SessionUiEvent::Unreachable { .. })
    });
    match connected {
        SessionUiEvent::Connected { verified, .. } => {
            assert!(
                verified,
                "managed brain started by ensure_with_options must pass HMAC owner_proof"
            );
        }
        SessionUiEvent::Unreachable { error } => panic!("managed brain failed to connect: {error}"),
        other => panic!("unexpected event: {other:?}"),
    }

    session
        .send(SessionCommand::Ask {
            text: "scroll down".to_string(),
            replay: false,
        })
        .unwrap();
    wait_for_event(
        &session,
        Duration::from_secs(15),
        |e| matches!(e, SessionUiEvent::TaskUpdated(t) if t.state == "done"),
    );

    // Shutdown must cleanly terminate the managed Python brain with zero orphans.
    session.shutdown();
    assert!(
        !brain::listening(free_addr),
        "managed brain must stop listening immediately after DesktopSession::shutdown"
    );

    let log_body = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(log_file.is_file(), "brain.log should be created at {:?}", log_file);
    assert!(!log_body.contains(&secret), "API key leaked into brain.log: {log_body}");
    let _ = std::fs::remove_dir_all(&log_dir);
}
