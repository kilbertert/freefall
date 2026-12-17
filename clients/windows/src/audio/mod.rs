//! Audio pipeline, Push-to-Talk microphone lifecycle, spoken replies (TTS),
//! on-device local STT management, and Live duplex voice controller.
//!
//! All decision logic, format conversion, metering, chunking, watchdogs,
//! cancellation, and state machines live here (OS-neutral and tested on any OS).
//! Windows-only WASAPI/waveIn/SAPI5/WinHTTP bindings live in `crate::win::audio`
//! and `crate::win::tts`.

pub mod live;
pub mod mic;
pub mod pcm;
pub mod speech;
pub mod tts;
