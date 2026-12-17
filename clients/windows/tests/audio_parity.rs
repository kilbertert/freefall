//! End-to-end 1:1 macOS-to-Windows parity tests for the Windows audio pipeline:
//! PCM conversion & discrete multi-channel channel-0 extraction, 20–40 ms
//! chunking, RMS dBFS metering, 2 s / 12 s listening watchdog, PTT-only mic
//! open invariant, SAPI/OpenAI TTS & instant cancellation, local STT catalog /
//! Handy reuse / `stt_language` sync / disclosure, and Live duplex voice +
//! barge-in flush.
//!
//! Completely offline: no real audio hardware, network, or machine paths.

use std::f64::consts::PI;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use freefall_client_core::media::{self, MediaKind};
use freefall_windows::audio::live::{
    LiveActivity, LiveEligibility, LiveProviders, LiveSessionController, LiveStart, LiveStartDecision, LiveState,
    LiveSupport, LiveTranscript, LiveTranscriptEffect, ReconnectLiveAction, Speaker,
};
use freefall_windows::audio::mic::{
    AudioInputDevice, AudioInputListing, ChunkCallback, LevelCallback, MicActivity, MicController, MicPipeline,
    MicrophoneChoice, MicrophonePermissionState, MicrophoneStream, PcmSink, compose_endpoint_friendly_name,
};
use freefall_windows::audio::pcm::{
    AudioLevel, CaptureKind, ChannelLayout, DEFAULT_CHUNK_BYTES, DEFAULT_CHUNK_SAMPLES, InputFormat, LIVE_MIC_STOPPED,
    ListeningWatchdog, MicrophoneAudioWatch, NO_AUDIO_WARNING, PcmChunker, PcmConverter, PillState, SampleFormat,
    TALK_MIC_STOPPED, TARGET_SAMPLE_RATE, WATCH_STOP_AFTER_S, WatchAction,
};
use freefall_windows::audio::speech::{
    DEFAULT_SPEECH_MODEL_ID, DiskModelStatus, FALLBACK_MAX_BYTES, LOCAL_SPEECH_MODELS, LocalSpeechModel,
    OnDeviceRecognizer, OnDeviceSpeechError, SpeechFallback, SpeechFallbackChoice, SpeechFallbackPath, SpeechInstall,
    SpeechModelManager, SpeechModelState, SpeechToolCommand, TalkAudioBuffer, VoiceConfig, bundled_speech_tool_command,
    detect_all_models_on_disk, detect_model_on_disk, first_run_voice_disclosure, fit_notice, handy_model_roots_from,
    live_refused_notice, models_root_from, on_device_speech_disclosure, parse_stt_language_toml,
    speech_recognition_note, sync_stt_language_toml,
};
use freefall_windows::audio::tts::{
    CLOUD_VOICES, CancelToken, OPENAI_TTS_CHUNK_BYTES, OPENAI_TTS_ENDPOINT, OPENAI_TTS_MAX_CHARS, OPENAI_TTS_MODEL,
    OPENAI_TTS_TIMEOUT_SECS, OpenAiSpeech, OpenAiTtsRequest, OpenAiTtsTransport, SpeechEngine, SpeechEngineKind,
    SpeechSettings, SpokenRepliesController, SystemVoiceInfo, TtsFetchError, openai_speed, sapi_rate,
};

// ------------------------------------------------------------------ Test doubles

#[derive(Default)]
struct RecordingSink {
    played: Mutex<Vec<Vec<u8>>>,
    flushes: AtomicUsize,
    stops: AtomicUsize,
}

impl RecordingSink {
    fn total_bytes(&self) -> usize {
        self.played.lock().unwrap().iter().map(Vec::len).sum()
    }

    fn chunks(&self) -> Vec<Vec<u8>> {
        self.played.lock().unwrap().clone()
    }

    fn flushes(&self) -> usize {
        self.flushes.load(Ordering::Acquire)
    }
}

impl PcmSink for RecordingSink {
    fn play(&self, pcm_le_24k_mono: &[u8]) {
        self.played.lock().unwrap().push(pcm_le_24k_mono.to_vec());
    }

    fn flush(&self) {
        self.flushes.fetch_add(1, Ordering::AcqRel);
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::AcqRel);
    }
}

struct FakeSystemEngine {
    spoken: Mutex<Vec<String>>,
    stops: AtomicUsize,
}

impl FakeSystemEngine {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            spoken: Mutex::new(Vec::new()),
            stops: AtomicUsize::new(0),
        })
    }

    fn spoken(&self) -> Vec<String> {
        self.spoken.lock().unwrap().clone()
    }

    fn stops(&self) -> usize {
        self.stops.load(Ordering::Acquire)
    }
}

impl SpeechEngine for FakeSystemEngine {
    fn name(&self) -> &'static str {
        "system"
    }

    fn speak(&self, text: &str) {
        self.spoken.lock().unwrap().push(text.trim().to_string());
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::AcqRel);
    }
}

struct FakeMic {
    device_uid: Option<String>,
    on_chunk: Option<ChunkCallback>,
    on_level: Option<LevelCallback>,
    running: bool,
    starts: usize,
    stops: usize,
    fail_start: Option<String>,
}

impl FakeMic {
    fn new() -> Self {
        Self {
            device_uid: None,
            on_chunk: None,
            on_level: None,
            running: false,
            starts: 0,
            stops: 0,
            fail_start: None,
        }
    }

    fn emit(&self, chunk: Vec<u8>) {
        if let Some(cb) = &self.on_chunk {
            cb(chunk);
        }
    }
}

impl MicrophoneStream for FakeMic {
    fn set_device_uid(&mut self, uid: Option<String>) {
        self.device_uid = uid;
    }

    fn set_callbacks(&mut self, on_chunk: Option<ChunkCallback>, on_level: Option<LevelCallback>) {
        self.on_chunk = on_chunk;
        self.on_level = on_level;
    }

    fn start(&mut self) -> Result<(), String> {
        self.starts += 1;
        if let Some(err) = &self.fail_start {
            return Err(err.clone());
        }
        self.running = true;
        Ok(())
    }

    fn stop(&mut self) {
        if self.running {
            self.running = false;
            self.stops += 1;
        }
    }

    fn is_running(&self) -> bool {
        self.running
    }
}

struct FakeListing {
    devices: Vec<AudioInputDevice>,
    queries: AtomicUsize,
}

impl FakeListing {
    fn new(devices: Vec<AudioInputDevice>) -> Self {
        Self {
            devices,
            queries: AtomicUsize::new(0),
        }
    }
}

impl AudioInputListing for FakeListing {
    fn input_devices(&self) -> Vec<AudioInputDevice> {
        self.queries.fetch_add(1, Ordering::AcqRel);
        self.devices.clone()
    }
}

fn sine_f32(freq_hz: f64, sample_rate: u32, frames: usize, amp: f32) -> Vec<f32> {
    (0..frames)
        .map(|i| amp * (2.0 * PI * freq_hz * i as f64 / f64::from(sample_rate)).sin() as f32)
        .collect()
}

fn interleave_stereo_f32(mono: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(mono.len() * 2);
    for &s in mono {
        out.push(s);
        out.push(s);
    }
    out
}

fn temp_test_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::AcqRel);
    let dir = std::env::temp_dir().join(format!("freefall-audio-parity-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ------------------------------------------------------------------ 1. PcmConverter & Discrete multi-channel

#[test]
fn pcm_converter_handles_all_rates_from_8khz_to_192khz() {
    for rate in [8_000u32, 16_000, 24_000, 44_100, 48_000, 96_000, 192_000] {
        let fmt = InputFormat::new(rate, 2, SampleFormat::F32, ChannelLayout::Standard).unwrap();
        let mut conv = PcmConverter::new(fmt).unwrap();
        let half_sec_frames = (rate / 2) as usize;
        let stereo = interleave_stereo_f32(&sine_f32(440.0, rate, half_sec_frames, 0.5));

        let out1 = conv.convert_f32(&stereo);
        let out2 = conv.convert_f32(&stereo);
        // 0.5 s at 24 kHz = 12,000 samples (small sinc tail < 40 ms held across buffers).
        assert!(
            out1.len() > 12_000 - DEFAULT_CHUNK_SAMPLES && out1.len() <= 12_000,
            "rate={rate}: out1 len={}",
            out1.len()
        );
        let total = out1.len() + out2.len();
        assert!(
            (total as isize - 24_000).abs() < DEFAULT_CHUNK_SAMPLES as isize,
            "rate={rate}: total={total}"
        );
        let peak = out1.iter().map(|&s| i32::from(s).abs()).max().unwrap_or(0);
        assert!(
            (14_000..18_000).contains(&peak),
            "rate={rate}: expected ~16384 peak, got {peak}"
        );
    }

    assert!(InputFormat::new(4_000, 1, SampleFormat::F32, ChannelLayout::Standard).is_err());
    assert!(InputFormat::new(384_000, 1, SampleFormat::F32, ChannelLayout::Standard).is_err());
    assert!(InputFormat::new(48_000, 0, SampleFormat::F32, ChannelLayout::Standard).is_err());
}

#[test]
fn pcm_converter_supports_f32_i16_and_i32_byte_streams() {
    let mono = sine_f32(440.0, 24_000, 960, 0.5);

    // F32 bytes
    let f32_bytes: Vec<u8> = mono.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut c_f32 =
        PcmConverter::new(InputFormat::new(24_000, 1, SampleFormat::F32, ChannelLayout::Standard).unwrap()).unwrap();
    let out_f32 = c_f32.convert_bytes(&f32_bytes);

    // I16 bytes
    let i16_samples: Vec<i16> = mono.iter().map(|&s| (s * 32768.0).round() as i16).collect();
    let i16_bytes = PcmChunker::little_endian(&i16_samples);
    let mut c_i16 =
        PcmConverter::new(InputFormat::new(24_000, 1, SampleFormat::I16, ChannelLayout::Standard).unwrap()).unwrap();
    let out_i16 = c_i16.convert_bytes(&i16_bytes);

    // I32 bytes
    let i32_bytes: Vec<u8> = mono
        .iter()
        .flat_map(|&s| ((f64::from(s) * 2_147_483_648.0).round() as i32).to_le_bytes())
        .collect();
    let mut c_i32 =
        PcmConverter::new(InputFormat::new(24_000, 1, SampleFormat::I32, ChannelLayout::Standard).unwrap()).unwrap();
    let out_i32 = c_i32.convert_bytes(&i32_bytes);

    assert_eq!(out_f32.len(), 960);
    assert_eq!(out_i16.len(), 960);
    assert_eq!(out_i32.len(), 960);
    for i in 0..960 {
        assert!((i32::from(out_f32[i]) - i32::from(out_i16[i])).abs() <= 1);
        assert!((i32::from(out_f32[i]) - i32::from(out_i32[i])).abs() <= 1);
    }

    // Non-finite f32 values sanitize to 0 without panic.
    let mut c_nan =
        PcmConverter::new(InputFormat::new(24_000, 1, SampleFormat::F32, ChannelLayout::Standard).unwrap()).unwrap();
    assert_eq!(
        c_nan.convert_f32(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
        [0, 0, 0]
    );
}

#[test]
fn discrete_multichannel_microphone_keeps_only_channel_zero() {
    // Parity with macOS `DiscreteMicrophoneTests.swift`: 2ch (mask=0), 3ch, and 9ch.
    for channels in [2u16, 3, 9] {
        let fmt = InputFormat::from_wasapi(48_000, channels, 32, true, Some(0)).unwrap();
        assert_eq!(fmt.layout, ChannelLayout::Discrete);

        let frames = 4_800usize;
        let ch0 = sine_f32(440.0, 48_000, frames, 0.25);
        let zeros = vec![0.0f32; frames];

        // Interleaved raw bytes: signal on ch0, zeros on ch1..N.
        let mut interleaved = Vec::with_capacity(frames * channels as usize);
        for &sample in &ch0 {
            interleaved.push(sample);
            interleaved.extend(std::iter::repeat_n(0.0f32, channels as usize - 1));
        }
        let mut conv = PcmConverter::new(fmt).unwrap();
        let samples = conv.convert_f32(&interleaved);
        assert!(samples.len() >= DEFAULT_CHUNK_SAMPLES);
        assert!(
            AudioLevel::rms(&samples) > 0.1,
            "channels={channels}: discrete ch0 must not be attenuated or zeroed"
        );

        // Planar check: ch0 silent, ch1..N loud -> output MUST be silent!
        let loud = vec![0.25f32; frames];
        let mut planes: Vec<&[f32]> = vec![&zeros];
        for _ in 1..channels {
            planes.push(&loud);
        }
        let mut conv_silent = PcmConverter::new(fmt).unwrap();
        let silent = conv_silent.convert_planar_f32(&planes);
        assert!(!silent.is_empty());
        assert!(
            AudioLevel::rms(&silent) < 0.001,
            "channels={channels}: channels 1..N must not contribute to discrete mono capture"
        );
    }

    // Standard stereo (dwChannelMask = SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT = 0x3) stays Standard.
    let stereo = InputFormat::from_wasapi(48_000, 2, 32, true, Some(0x3)).unwrap();
    assert_eq!(stereo.layout, ChannelLayout::Standard);
}

// ------------------------------------------------------------------ 2. PcmChunker & AudioLevel

#[test]
fn pcm_chunker_emits_40ms_little_endian_and_flushes_tail() {
    let mut c = PcmChunker::default();
    assert_eq!(c.samples_per_chunk(), DEFAULT_CHUNK_SAMPLES);
    assert_eq!(c.bytes_per_chunk(), DEFAULT_CHUNK_BYTES);

    let chunks = c.push(&vec![0x0102i16; 2_000]);
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].len(), 1_920);
    assert_eq!(chunks[0][0], 0x02);
    assert_eq!(chunks[0][1], 0x01);

    let tail = c.flush().unwrap();
    assert_eq!(tail.len(), 160); // (2000 - 1920) * 2
    assert_eq!(c.flush(), None);

    // 20 ms valid, out-of-range rejected.
    let c20 = PcmChunker::new(20, TARGET_SAMPLE_RATE).unwrap();
    assert_eq!(c20.samples_per_chunk(), 480);
    assert_eq!(c20.bytes_per_chunk(), 960);
    assert!(PcmChunker::new(19, TARGET_SAMPLE_RATE).is_err());
    assert!(PcmChunker::new(41, TARGET_SAMPLE_RATE).is_err());
}

#[test]
fn audio_level_maps_minus_50_to_0_dbfs_linearly() {
    assert_eq!(AudioLevel::rms(&[]), 0.0);
    assert_eq!(AudioLevel::level(&[]), 0.0);
    assert_eq!(AudioLevel::level(&[0i16; 100]), 0.0);
    assert!(AudioLevel::dbfs(&[0i16; 100]).is_infinite());

    // Full scale (32768 equivalent -> -32768): 0 dBFS -> level 1.0
    assert!((AudioLevel::level(&[-32768i16; 64]) - 1.0).abs() < 1e-6);

    // -25 dBFS -> rms = 10^(-25/20) ~= 0.056234 -> sample ~= 1843 -> level ~= 0.5
    let mid = (32768.0 * 10.0_f64.powf(-25.0 / 20.0)).round() as i16;
    assert!((AudioLevel::level(&[mid; 64]) - 0.5).abs() < 0.01);

    // -50 dBFS or quieter -> level 0.0
    let floor = (32768.0 * 10.0_f64.powf(-55.0 / 20.0)).round() as i16;
    assert_eq!(AudioLevel::level(&[floor; 64]), 0.0);

    // Loud vs quiet sine parity with ClientTests.swift:800
    let loud: Vec<i16> = (0..480).map(|i| (16000.0 * (i as f64 / 3.0).sin()) as i16).collect();
    let quiet: Vec<i16> = loud.iter().map(|&v| v / 100).collect();
    assert!(AudioLevel::level(&loud) > 0.8);
    assert!(AudioLevel::level(&quiet) < AudioLevel::level(&loud));
}

// ------------------------------------------------------------------ 3. 2 s / 12 s Watchdog & Confirmation protection

#[test]
fn watchdog_warns_at_2s_recovers_on_pcm_and_stops_at_12s() {
    // Pure MicrophoneAudioWatch parity
    let mut watch = MicrophoneAudioWatch::new(2.0);
    watch.start(10.0);
    assert!(!watch.check(11.9));
    assert!(watch.check(12.0));
    assert!(!watch.check(15.0)); // once per stall
    assert!(watch.pcm(16.0)); // recovers
    assert!(!watch.pcm(16.1)); // not another recovery
    assert!(!watch.check(17.9));
    assert!(watch.check(18.1)); // new stall warns once
    watch.stop();
    assert!(!watch.check(30.0));
    assert!(!watch.pcm(30.1));

    // Full 2 s / 12 s state machine: Live mode
    let mut wd = ListeningWatchdog::default();
    let gen1 = wd.start(CaptureKind::Live, 100.0);
    assert_eq!(wd.check(101.9, &PillState::Listening), WatchAction::None);
    assert_eq!(
        wd.check(102.1, &PillState::Listening),
        WatchAction::ShowWarning(NO_AUDIO_WARNING)
    );
    // Already showing warning: no duplicate action.
    assert_eq!(
        wd.check(102.35, &PillState::Error(NO_AUDIO_WARNING.into())),
        WatchAction::None
    );
    // Overlay 4 s error reset returns pill to Idle -> watchdog re-shows warning!
    assert_eq!(
        wd.check(106.5, &PillState::Idle),
        WatchAction::ShowWarning(NO_AUDIO_WARNING)
    );
    // Just before 12 s: still alive.
    assert_eq!(
        wd.check(
            100.0 + WATCH_STOP_AFTER_S - 0.1,
            &PillState::Error(NO_AUDIO_WARNING.into())
        ),
        WatchAction::None
    );
    // At 12 s: stops Live with exact message.
    assert_eq!(
        wd.check(100.0 + WATCH_STOP_AFTER_S, &PillState::Error(NO_AUDIO_WARNING.into())),
        WatchAction::StopCapture {
            kind: CaptureKind::Live,
            message: LIVE_MIC_STOPPED,
        }
    );
    assert!(!wd.is_active());

    // Push-to-Talk stops at 12 s with PTT message, and ignores late PCM from earlier run.
    let gen2 = wd.start(CaptureKind::PushToTalk, 200.0);
    assert_ne!(gen1, gen2);
    // Late callback from gen1 does NOT reset gen2's timer!
    assert_eq!(wd.on_pcm(gen1, 201.0, &PillState::Listening), WatchAction::None);
    assert_eq!(
        wd.check(202.1, &PillState::Listening),
        WatchAction::ShowWarning(NO_AUDIO_WARNING)
    );
    assert_eq!(
        wd.check(200.0 + WATCH_STOP_AFTER_S, &PillState::Error(NO_AUDIO_WARNING.into())),
        WatchAction::StopCapture {
            kind: CaptureKind::PushToTalk,
            message: TALK_MIC_STOPPED,
        }
    );
}

#[test]
fn watchdog_never_overwrites_waiting_confirmation_pill() {
    let mut wd = ListeningWatchdog::default();
    let generation = wd.start(CaptureKind::Live, 0.0);

    // Confirmation pill is up when stall hits 2 s -> warning suppressed, never overwrites Waiting!
    assert_eq!(wd.check(2.1, &PillState::Waiting), WatchAction::None);
    assert!(wd.warning_showing());
    // Recovery while Waiting also never overwrites Waiting!
    assert_eq!(wd.on_pcm(generation, 2.5, &PillState::Waiting), WatchAction::None);

    // New stall while Waiting, then user finishes confirmation (pill -> Idle) -> warning appears.
    assert_eq!(wd.check(5.0, &PillState::Waiting), WatchAction::None);
    assert_eq!(
        wd.check(5.25, &PillState::Idle),
        WatchAction::ShowWarning(NO_AUDIO_WARNING)
    );
    // PCM returns while pill shows warning -> recovers back to Listening!
    assert_eq!(
        wd.on_pcm(generation, 5.5, &PillState::Error(NO_AUDIO_WARNING.into())),
        WatchAction::RecoverListening
    );
}

// ------------------------------------------------------------------ 4. Mic choice, pipeline & PTT-only open invariant

#[test]
fn microphone_choice_and_ptt_only_open_invariant() {
    let devs = vec![
        AudioInputDevice::new(0, "{0.0.1.00000000}.{mic-a}", "USB Condenser Mic"),
        AudioInputDevice::new(1, "{0.0.1.00000000}.{mic-b}", "Laptop Array"),
    ];
    assert_eq!(MicrophoneChoice::resolve(None, &devs), None);
    assert_eq!(
        MicrophoneChoice::resolve(Some("{0.0.1.00000000}.{mic-b}"), &devs).map(|d| d.id),
        Some(1)
    );
    assert_eq!(MicrophoneChoice::resolve(Some("missing"), &devs), None);
    assert_eq!(MicrophoneChoice::label(None, &devs), "System default");
    assert_eq!(
        MicrophoneChoice::label(Some("{0.0.1.00000000}.{mic-a}"), &devs),
        "USB Condenser Mic"
    );
    assert_eq!(
        MicrophoneChoice::label(Some("missing"), &devs),
        "Not connected, using the system default"
    );
    assert!(MicrophonePermissionState::SETTINGS_REMEDY.contains("Privacy & security > Microphone"));

    let mut ctrl = MicController::new(FakeMic::new(), FakeListing::new(devs));
    ctrl.set_saved_uid(Some("{0.0.1.00000000}.{mic-b}".into()));

    // Enumerating devices MUST NEVER open the capture stream!
    assert_eq!(ctrl.list_devices().len(), 2);
    assert_eq!(ctrl.chosen_label(), "Laptop Array");
    assert!(!ctrl.is_open());
    assert_eq!(ctrl.stream().starts, 0);

    // Hold PTT -> opens capture stream with resolved UID.
    let received = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let recv_cb = Arc::clone(&received);
    let generation = ctrl
        .start_ptt(10.0, Arc::new(move |chunk| recv_cb.lock().unwrap().push(chunk)), None)
        .unwrap();
    assert_eq!(ctrl.activity(), MicActivity::PushToTalk);
    assert!(ctrl.is_open());
    assert_eq!(ctrl.stream().starts, 1);
    assert_eq!(ctrl.stream().device_uid.as_deref(), Some("{0.0.1.00000000}.{mic-b}"));

    ctrl.stream().emit(vec![0u8; DEFAULT_CHUNK_BYTES]);
    assert_eq!(received.lock().unwrap().len(), 1);
    assert_eq!(
        ctrl.note_pcm(generation, 10.5, &PillState::Listening),
        WatchAction::None
    );

    // Release PTT -> closes capture stream immediately.
    ctrl.stop_ptt();
    assert_eq!(ctrl.activity(), MicActivity::Closed);
    assert!(!ctrl.is_open());
    assert_eq!(ctrl.stream().stops, 1);

    // Watchdog 12 s stop closes an open Live mic immediately.
    let _gen_live = ctrl.start_live(50.0, Arc::new(|_| {}), None).unwrap();
    assert_eq!(ctrl.activity(), MicActivity::Live);
    assert!(ctrl.is_open());
    assert_eq!(
        ctrl.check_watchdog(52.1, &PillState::Listening),
        WatchAction::ShowWarning(NO_AUDIO_WARNING)
    );
    assert_eq!(
        ctrl.check_watchdog(50.0 + WATCH_STOP_AFTER_S, &PillState::Error(NO_AUDIO_WARNING.into())),
        WatchAction::StopCapture {
            kind: CaptureKind::Live,
            message: LIVE_MIC_STOPPED,
        }
    );
    assert_eq!(ctrl.activity(), MicActivity::Closed);
    assert!(!ctrl.is_open());
    assert_eq!(ctrl.stream().stops, 2);

    // Failed start leaves mic closed and watchdog inactive.
    ctrl.stream_mut().fail_start = Some("device busy".into());
    assert!(ctrl.start_ptt(100.0, Arc::new(|_| {}), None).is_err());
    assert_eq!(ctrl.activity(), MicActivity::Closed);
    assert_eq!(ctrl.check_watchdog(120.0, &PillState::Idle), WatchAction::None);
}

#[test]
fn mic_pipeline_emits_silent_buffers_as_pcm_and_flushes_on_stop() {
    let mut pipe = MicPipeline::default();
    let chunks = Arc::new(AtomicUsize::new(0));
    let last_level = Arc::new(Mutex::new(-1.0f64));
    let c_ref = Arc::clone(&chunks);
    let l_ref = Arc::clone(&last_level);
    pipe.set_callbacks(
        Some(Arc::new(move |_| {
            c_ref.fetch_add(1, Ordering::AcqRel);
        })),
        Some(Arc::new(move |lv| {
            *l_ref.lock().unwrap() = lv;
        })),
    );
    // 200 ms of 48 kHz stereo silence -> ~4-5 chunks of 40 ms with level 0.0
    let fmt = InputFormat::new(48_000, 2, SampleFormat::F32, ChannelLayout::Standard).unwrap();
    pipe.handle_f32(fmt, &vec![0.0f32; 48_000 / 5 * 2]).unwrap();
    let before_flush = chunks.load(Ordering::Acquire);
    assert!((4..=5).contains(&before_flush), "got {before_flush} chunks");
    assert_eq!(*last_level.lock().unwrap(), 0.0);
    pipe.flush();
    assert!(chunks.load(Ordering::Acquire) >= before_flush);
}

// ------------------------------------------------------------------ 5. TTS: System / OpenAI / Off, rate formula, instant cancel

#[test]
fn tts_rate_formula_voices_and_request_formatting() {
    assert_eq!(CLOUD_VOICES.len(), 9);
    assert_eq!(
        CLOUD_VOICES,
        [
            "alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer"
        ]
    );
    assert_eq!(OPENAI_TTS_ENDPOINT, "https://api.openai.com/v1/audio/speech");
    assert_eq!(OPENAI_TTS_MODEL, "gpt-4o-mini-tts");
    assert_eq!(OPENAI_TTS_TIMEOUT_SECS, 20);
    assert_eq!(OPENAI_TTS_CHUNK_BYTES, 4_800);

    // Exact rate formula: 2^((rate - 0.5) * 2)
    assert_eq!(openai_speed(0.0), 0.5);
    assert_eq!(openai_speed(0.5), 1.0);
    assert_eq!(openai_speed(1.0), 2.0);
    assert_eq!(openai_speed(0.25), 0.71);
    assert_eq!(openai_speed(0.75), 1.41);
    assert_eq!(openai_speed(-5.0), 0.5);
    assert_eq!(openai_speed(9.0), 2.0);

    // SAPI5 rate mapping (-10..=10)
    assert_eq!(sapi_rate(0.0), -10);
    assert_eq!(sapi_rate(0.5), 0);
    assert_eq!(sapi_rate(1.0), 10);

    // Blank utterances return None; long utterances cap at 4000 chars; unknown voice -> "alloy"
    assert!(OpenAiTtsRequest::build("sk-test", "coral", 0.5, "   \n\t ").is_none());
    let long = "a".repeat(OPENAI_TTS_MAX_CHARS + 500);
    let req = OpenAiTtsRequest::build("sk-test", "unknown-voice", 0.5, &long).unwrap();
    assert_eq!(req.input.chars().count(), OPENAI_TTS_MAX_CHARS);
    assert_eq!(req.voice, "alloy");
    assert_eq!(req.authorization_header(), "Bearer sk-test");

    let escaped = OpenAiTtsRequest::build("sk-test", "nova", 1.0, "Say \"hi\"\nnow").unwrap();
    assert_eq!(
        escaped.body_json,
        r#"{"input":"Say \"hi\"\nnow","model":"gpt-4o-mini-tts","response_format":"pcm","speed":2,"voice":"nova"}"#
    );

    let info = SystemVoiceInfo {
        id: "v1".into(),
        name: "Microsoft Zira".into(),
        language: "en-US".into(),
    };
    assert_eq!(info.display_name(), "Microsoft Zira (en-US)");
}

#[test]
fn openai_tts_streams_chunks_falls_back_before_first_chunk_and_never_leaks_key() {
    struct ScriptedTransport {
        outcomes: Mutex<Vec<Result<Vec<Vec<u8>>, TtsFetchError>>>,
        partial_then_err: AtomicBool,
    }

    impl OpenAiTtsTransport for ScriptedTransport {
        fn stream(
            &self,
            _req: &OpenAiTtsRequest,
            _cancel: &Arc<CancelToken>,
            on_bytes: &mut dyn FnMut(&[u8]) -> bool,
        ) -> Result<(), TtsFetchError> {
            if self.partial_then_err.swap(false, Ordering::AcqRel) {
                let _ = on_bytes(&vec![0x11; OPENAI_TTS_CHUNK_BYTES]);
                return Err(TtsFetchError::Network("connection reset".into()));
            }
            let next = self.outcomes.lock().unwrap().remove(0);
            match next {
                Ok(parts) => {
                    for p in parts {
                        if !on_bytes(&p) {
                            return Err(TtsFetchError::Cancelled);
                        }
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
    }

    let sink = Arc::new(RecordingSink::default());
    let fallback = FakeSystemEngine::new();
    let secret_key = "sk-never-leak-this-secret";
    let transport = Arc::new(ScriptedTransport {
        outcomes: Mutex::new(vec![
            // Line 1: streams 4800 + 2000 + 2800 + 101 bytes -> 2 full chunks + 100 trailing even bytes
            Ok(vec![vec![1u8; 2_000], vec![2u8; 7_600], vec![3u8; 101]]),
            // Line 2: HTTP 429 before any audio played -> MUST fall back to System voice
            Err(TtsFetchError::Status(429)),
        ]),
        partial_then_err: AtomicBool::new(false),
    });

    let speech = OpenAiSpeech::new(
        secret_key,
        "coral",
        0.5,
        Arc::clone(&sink) as Arc<dyn PcmSink>,
        Arc::clone(&transport) as Arc<dyn OpenAiTtsTransport>,
        Some(Arc::clone(&fallback) as Arc<dyn SpeechEngine>),
    );
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_ref = Arc::clone(&errors);
    speech.set_on_error(Some(Arc::new(move |m| err_ref.lock().unwrap().push(m))));

    speech.speak("first line");
    speech.speak("second line fails");
    assert!(speech.wait_idle(Duration::from_secs(5)));

    assert_eq!(sink.chunks().len(), 3);
    assert_eq!(sink.chunks()[0].len(), 4_800);
    assert_eq!(sink.chunks()[1].len(), 4_800);
    assert_eq!(sink.chunks()[2].len(), 100);
    assert_eq!(sink.total_bytes(), 9_700);
    assert_eq!(fallback.spoken(), vec!["second line fails"]);
    let errs = errors.lock().unwrap().clone();
    assert_eq!(errs.len(), 1);
    assert!(errs[0].contains("HTTP 429"));
    assert!(!errs[0].contains(secret_key));

    // Line 3: fails AFTER first chunk already played -> MUST NOT repeat on fallback!
    transport.partial_then_err.store(true, Ordering::Release);
    speech.speak("third line mid-stream fail");
    assert!(speech.wait_idle(Duration::from_secs(5)));
    assert_eq!(fallback.spoken(), vec!["second line fails"]);
}

#[test]
fn tts_instant_cancellation_on_stop_escape_twice_and_ptt_press() {
    struct BlockingTransport {
        entered: Mutex<bool>,
        cv: Condvar,
        aborted: Arc<(Mutex<bool>, Condvar)>,
        abort_calls: Arc<AtomicUsize>,
    }

    impl OpenAiTtsTransport for BlockingTransport {
        fn stream(
            &self,
            _req: &OpenAiTtsRequest,
            cancel: &Arc<CancelToken>,
            on_bytes: &mut dyn FnMut(&[u8]) -> bool,
        ) -> Result<(), TtsFetchError> {
            // Register an active-abort hook (same pattern as WinHTTP closing HINTERNET):
            // the stream blocks on `aborted` without polling until `cancel.cancel()` fires it.
            let aborted = Arc::clone(&self.aborted);
            let calls = Arc::clone(&self.abort_calls);
            cancel.on_cancel(move || {
                calls.fetch_add(1, Ordering::AcqRel);
                let mut flag = aborted.0.lock().unwrap();
                *flag = true;
                aborted.1.notify_all();
            });
            {
                let mut e = self.entered.lock().unwrap();
                *e = true;
                self.cv.notify_all();
            }
            let mut flag = self.aborted.0.lock().unwrap();
            while !*flag {
                flag = self.aborted.1.wait_timeout(flag, Duration::from_secs(5)).unwrap().0;
                assert!(
                    *flag,
                    "blocking transport must be woken immediately by CancelToken::on_cancel"
                );
            }
            let _ = on_bytes(&vec![0x55; OPENAI_TTS_CHUNK_BYTES]);
            Err(TtsFetchError::Cancelled)
        }
    }

    let sink = Arc::new(RecordingSink::default());
    let fallback = FakeSystemEngine::new();
    let abort_calls = Arc::new(AtomicUsize::new(0));
    let transport = Arc::new(BlockingTransport {
        entered: Mutex::new(false),
        cv: Condvar::new(),
        aborted: Arc::new((Mutex::new(false), Condvar::new())),
        abort_calls: Arc::clone(&abort_calls),
    });

    let mut ctrl = SpokenRepliesController::new();
    // Default is Off (opt-in)
    assert_eq!(ctrl.active_engine_name(), None);
    assert!(!ctrl.speak_say("ignored while off", false, false));

    // Configure OpenAI with key
    let sink_c = Arc::clone(&sink);
    let fb_c = Arc::clone(&fallback);
    let tr_c = Arc::clone(&transport);
    ctrl.configure(
        SpeechSettings {
            enabled: true,
            engine: SpeechEngineKind::OpenAi,
            voice: Some("sage".into()),
            rate: 0.5,
        },
        Some("sk-valid"),
        move |_, _| Arc::clone(&fb_c) as Arc<dyn SpeechEngine>,
        move |key, voice, rate, fb| {
            Arc::new(OpenAiSpeech::new(
                key,
                voice,
                rate,
                Arc::clone(&sink_c) as Arc<dyn PcmSink>,
                Arc::clone(&tr_c) as Arc<dyn OpenAiTtsTransport>,
                Some(fb),
            ))
        },
    );
    assert_eq!(ctrl.active_engine_name(), Some("openai"));

    // Live active or stopped -> say is NOT spoken via TTS!
    assert!(!ctrl.speak_say("suppressed in live", true, false));
    assert!(!ctrl.speak_say("suppressed while stopped", false, true));

    // Speak two lines; wait for first request to enter transport, then cancel via PTT press!
    assert!(ctrl.speak_say("line one", false, false));
    assert!(ctrl.speak_say("line two queued", false, false));
    {
        let mut entered = transport.entered.lock().unwrap();
        while !*entered {
            entered = transport.cv.wait_timeout(entered, Duration::from_secs(2)).unwrap().0;
        }
    }
    ctrl.cancel_on_ptt_press();
    assert_eq!(
        abort_calls.load(Ordering::Acquire),
        1,
        "active abort hook fired exactly once"
    );
    assert!(sink.flushes() >= 1);
    assert!(fallback.stops() >= 1);
    assert_eq!(sink.total_bytes(), 0); // cancelled chunk never played!

    // Esc-twice and Stop triggers also invoke immediate stop.
    let flushes_before = sink.flushes();
    ctrl.cancel_on_escape_twice();
    ctrl.cancel_on_stop();
    assert_eq!(sink.flushes(), flushes_before + 2);

    // OpenAI without API key falls back cleanly to System; Off disables engine.
    let fb2 = FakeSystemEngine::new();
    let fb2_ref = Arc::clone(&fb2);
    ctrl.configure(
        SpeechSettings {
            enabled: true,
            engine: SpeechEngineKind::OpenAi,
            voice: Some("coral".into()),
            rate: 0.5,
        },
        Some("   "),
        move |voice, _| {
            assert_eq!(voice, None, "OpenAI voice name must not leak into System voice");
            Arc::clone(&fb2_ref) as Arc<dyn SpeechEngine>
        },
        |_, _, _, _| panic!("OpenAI engine must not be built without a key"),
    );
    assert_eq!(ctrl.active_engine_name(), Some("system"));
    assert!(ctrl.speak_say("spoken locally", false, false));
    assert_eq!(fb2.spoken(), vec!["spoken locally"]);

    ctrl.configure(
        SpeechSettings {
            enabled: true,
            engine: SpeechEngineKind::Off,
            voice: None,
            rate: 0.5,
        },
        None,
        |_, _| panic!("Off must not construct System"),
        |_, _, _, _| panic!("Off must not construct OpenAI"),
    );
    assert_eq!(ctrl.active_engine_name(), None);
}

// ------------------------------------------------------------------ 6. On-device local STT, Handy reuse, stt_language & disclosure

#[test]
fn local_speech_catalog_paths_and_handy_reuse_detection() {
    assert_eq!(LOCAL_SPEECH_MODELS.len(), 4);
    assert_eq!(DEFAULT_SPEECH_MODEL_ID, "parakeet:v3");
    assert_eq!(LocalSpeechModel::default_model().id, "parakeet:v3");
    assert_eq!(LocalSpeechModel::all().iter().filter(|m| m.is_default()).count(), 1);
    assert_eq!(LocalSpeechModel::named(Some("parakeet:v3")).unwrap().size, "670 MB");
    assert_eq!(
        LocalSpeechModel::named(Some("canary:180m-flash")).unwrap().size,
        "580 MB"
    );
    assert_eq!(LocalSpeechModel::named(Some("whisper:small")).unwrap().size, "250 MB");
    assert_eq!(LocalSpeechModel::named(Some("whisper:turbo")).unwrap().size, "1.1 GB");

    // Windows path resolution (%LOCALAPPDATA%\Freefall\models + Handy reuse folders)
    let root = models_root_from(None, Some("C:\\AppData\\Local"), Some("C:\\Profile"));
    assert_eq!(
        root,
        PathBuf::from("C:\\AppData\\Local").join("Freefall").join("models")
    );
    let override_root = models_root_from(Some("D:\\CustomModels"), Some("C:\\AppData\\Local"), None);
    assert_eq!(override_root, PathBuf::from("D:\\CustomModels"));

    let handy = handy_model_roots_from(Some("C:\\AppData\\Roaming"), Some("C:\\AppData\\Local"));
    assert_eq!(
        handy,
        vec![
            PathBuf::from("C:\\AppData\\Roaming")
                .join("com.pais.handy")
                .join("models"),
            PathBuf::from("C:\\AppData\\Local")
                .join("com.pais.handy")
                .join("models"),
        ]
    );

    // Real sparse-file disk detection for Freefall install + Handy reuse + incomplete file!
    let base = temp_test_dir("handy");
    let ff_models = base.join("freefall-models");
    let handy_roaming = base.join("handy-roaming");

    // Populate parakeet:v3 in Freefall folder with exact file sizes (sparse: 0 disk blocks!).
    let parakeet = LocalSpeechModel::named(Some("parakeet:v3")).unwrap();
    let pk_dir = ff_models.join(parakeet.folder);
    fs::create_dir_all(&pk_dir).unwrap();
    for f in parakeet.files {
        let fp = pk_dir.join(f.local_name);
        if let Some(parent) = fp.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        File::create(&fp).unwrap().set_len(f.size_bytes).unwrap();
    }

    // Populate whisper:small in Handy folder using remote_name layout (`onnx/...`).
    let wsmall = LocalSpeechModel::named(Some("whisper:small")).unwrap();
    let handy_ws_dir = handy_roaming.join(wsmall.folder);
    for f in wsmall.files {
        let fp = handy_ws_dir.join(f.remote_name);
        if let Some(parent) = fp.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        File::create(&fp).unwrap().set_len(f.size_bytes).unwrap();
    }

    // Populate canary:180m-flash with one truncated file -> must report Missing!
    let canary = LocalSpeechModel::named(Some("canary:180m-flash")).unwrap();
    let canary_dir = ff_models.join(canary.folder);
    fs::create_dir_all(&canary_dir).unwrap();
    for (idx, f) in canary.files.iter().enumerate() {
        let fp = canary_dir.join(f.local_name);
        let size = if idx == 0 { f.size_bytes - 1 } else { f.size_bytes };
        File::create(&fp).unwrap().set_len(size).unwrap();
    }

    let handy_vec = vec![handy_roaming.clone()];
    assert_eq!(
        detect_model_on_disk("parakeet:v3", &ff_models, &handy_vec),
        DiskModelStatus::InstalledInFreefall(pk_dir)
    );
    assert_eq!(
        detect_model_on_disk("whisper:small", &ff_models, &handy_vec),
        DiskModelStatus::ReusableFromHandy(handy_ws_dir)
    );
    assert_eq!(
        detect_model_on_disk("canary:180m-flash", &ff_models, &handy_vec),
        DiskModelStatus::Missing
    );
    assert_eq!(
        detect_model_on_disk("whisper:turbo", &ff_models, &handy_vec),
        DiskModelStatus::Missing
    );
    assert_eq!(detect_all_models_on_disk(&ff_models, &handy_vec).len(), 4);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn speech_install_state_machine_and_bundled_tool_runner() {
    // Pure state machine parity with SpeechInstallTests.swift
    let mut s = SpeechInstall::new();
    assert_eq!(s.working(), None);
    for m in LocalSpeechModel::all() {
        s.status_line(&format!("{} missing", m.id));
    }
    assert!(s.installed().is_empty());
    assert_eq!(s.state("parakeet:v3"), SpeechModelState::Missing);

    assert!(s.begin("parakeet:v3"));
    assert_eq!(s.progress("parakeet:v3"), Some(0.0));
    assert!(!s.begin("whisper:small")); // one at a time
    s.install_line("progress 0.25");
    s.install_line("progress 0.68");
    s.install_line("progress 0.5"); // monotonic: never goes back
    assert_eq!(s.progress("parakeet:v3"), Some(0.68));
    s.status_line("parakeet:v3 missing"); // status refresh does not reset active download
    assert_eq!(s.progress("parakeet:v3"), Some(0.68));
    s.install_line("ready");
    assert_eq!(s.ended().as_deref(), Some("parakeet:v3"));
    assert_eq!(s.installed(), vec!["parakeet:v3"]);
    assert!(!s.begin("parakeet:v3")); // already ready

    // Hash mismatch error can be retried
    assert!(s.begin("whisper:small"));
    s.install_line("error The downloaded file vocab.json is not the expected one. Try again.");
    assert_eq!(s.ended(), None);
    assert_eq!(
        s.state("whisper:small"),
        SpeechModelState::Failed("The downloaded file vocab.json is not the expected one. Try again.".into())
    );
    assert!(s.begin("whisper:small"));
    s.cancel();
    assert_eq!(s.state("whisper:small"), SpeechModelState::Missing);
    s.install_line("ready"); // late line ignored after cancel
    assert_eq!(s.state("whisper:small"), SpeechModelState::Missing);

    // Early exit without ready -> failed
    assert!(s.begin("canary:180m-flash"));
    s.install_line("progress 0.1");
    assert_eq!(s.ended(), None);
    assert_eq!(
        s.state("canary:180m-flash"),
        SpeechModelState::Failed("The download stopped. Try again.".into())
    );

    // Removal error extraction
    assert_eq!(SpeechModelState::removal_error(true, &["missing".into()]), None);
    assert_eq!(
        SpeechModelState::removal_error(false, &["Traceback".into(), "error Permission denied".into()]).as_deref(),
        Some("Permission denied")
    );
    assert_eq!(
        SpeechModelState::removal_error(false, &[]).as_deref(),
        Some("The speech model could not be removed.")
    );

    // Bundled brain tool path matches <install>\brain\python\python.exe
    let dir = temp_test_dir("bundled-speech");
    let py = dir.join("brain").join("python").join("python.exe");
    fs::create_dir_all(py.parent().unwrap()).unwrap();
    fs::create_dir_all(dir.join("bin")).unwrap();
    fs::write(&py, b"").unwrap();
    let exe = dir.join("bin").join("freefall-windows.exe");
    let cmd = bundled_speech_tool_command(&exe, &["install", "parakeet:v3"]).unwrap();
    assert_eq!(cmd.program, py);
    assert_eq!(
        cmd.args,
        [
            "-I",
            "-B",
            "-u",
            "-m",
            "freefall.cli",
            "speech-model",
            "install",
            "parakeet:v3"
        ]
    );

    // SpeechModelManager reports unavailable cleanly when no bundled tool exists (all OSes).
    let mut missing_mgr = SpeechModelManager::with_tool(|_| None::<SpeechToolCommand>);
    assert!(missing_mgr.refresh().is_err());
    assert!(!missing_mgr.available);
    missing_mgr.cancel();
    assert_eq!(missing_mgr.working(), None);

    // Spawn failure in `install()` unlocks `working()` and marks model Failed so retries work!
    let mut bad_spawn_mgr = SpeechModelManager::with_tool(|_| {
        Some(SpeechToolCommand {
            program: PathBuf::from("freefall-nonexistent-speech-tool-xyz"),
            args: vec![],
        })
    });
    assert!(bad_spawn_mgr.install("parakeet:v3", |_| {}).is_err());
    assert_eq!(bad_spawn_mgr.working(), None, "spawn failure must unlock working");
    assert!(matches!(
        bad_spawn_mgr.flow.state("parakeet:v3"),
        SpeechModelState::Failed(_)
    ));
    // Subsequent install attempt is NOT permanently blocked by stale working state.
    assert!(bad_spawn_mgr.install("whisper:small", |_| {}).is_err());
    assert_eq!(bad_spawn_mgr.working(), None);

    // CancelToken executes abort hooks at most once, and runs immediately if already cancelled.
    let token = CancelToken::new();
    let hook_hits = Arc::new(AtomicUsize::new(0));
    let h1 = Arc::clone(&hook_hits);
    token.on_cancel(move || {
        h1.fetch_add(1, Ordering::AcqRel);
    });
    token.cancel();
    token.cancel();
    assert_eq!(hook_hits.load(Ordering::Acquire), 1);
    let h2 = Arc::clone(&hook_hits);
    token.on_cancel(move || {
        h2.fetch_add(1, Ordering::AcqRel);
    });
    assert_eq!(hook_hits.load(Ordering::Acquire), 2);

    // Windows endpoint friendly-name composition (PKEY_Device_FriendlyName ,14 vs ,2 + {b3f8fa53...},6).
    assert_eq!(
        compose_endpoint_friendly_name(Some("Microphone (USB Audio)"), Some("Microphone"), Some("USB Audio"))
            .as_deref(),
        Some("Microphone (USB Audio)")
    );
    assert_eq!(
        compose_endpoint_friendly_name(None, Some("Microphone"), Some("Blue Yeti")).as_deref(),
        Some("Microphone (Blue Yeti)")
    );
    assert_eq!(
        compose_endpoint_friendly_name(None, Some("Blue Yeti"), Some("Blue Yeti")).as_deref(),
        Some("Blue Yeti")
    );
    assert_eq!(
        compose_endpoint_friendly_name(None, Some("Microphone"), None).as_deref(),
        Some("Microphone")
    );
    assert_eq!(
        compose_endpoint_friendly_name(None, None, Some("Realtek(R) Audio")).as_deref(),
        Some("Realtek(R) Audio")
    );
    assert_eq!(compose_endpoint_friendly_name(None, Some(" "), None), None);

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn speech_model_manager_cross_thread_cancel_leaves_missing_and_sets_models_dir_env() {
    let dir = temp_test_dir("cancel-env");
    let custom_models_dir = dir.join("custom-models-root");
    let env_out = dir.join("env.txt");

    // 1. Subprocess receives FREEFALL_MODELS_DIR aligned with models_dir when unset.
    let env_script = dir.join("check-env.sh");
    fs::write(
        &env_script,
        format!(
            "#!/bin/sh\nprintf '%s' \"$FREEFALL_MODELS_DIR\" > \"{}\"\necho \"parakeet:v3 missing\"\n",
            env_out.display()
        ),
    )
    .unwrap();
    let s1 = env_script.clone();
    let mut env_mgr = SpeechModelManager::with_tool(move |args| {
        let mut a = vec![s1.to_string_lossy().into_owned()];
        a.extend(args.iter().map(|s| (*s).to_string()));
        Some(SpeechToolCommand {
            program: PathBuf::from("sh"),
            args: a,
        })
    });
    env_mgr.set_models_dir(custom_models_dir.clone());
    env_mgr.refresh().unwrap();
    if std::env::var_os("FREEFALL_MODELS_DIR").is_none_or(|v| v.is_empty()) {
        assert_eq!(
            fs::read_to_string(&env_out).unwrap(),
            custom_models_dir.to_string_lossy()
        );
    }

    // 2. Cross-thread SpeechCancelHandle::kill() leaves model Missing (NOT Failed!).
    let slow_script = dir.join("slow-install.sh");
    fs::write(&slow_script, "#!/bin/sh\necho \"progress 0.25\"\nexec sleep 30\n").unwrap();
    let s2 = slow_script.clone();
    let mut mgr = SpeechModelManager::with_tool(move |args| {
        let mut a = vec![s2.to_string_lossy().into_owned()];
        a.extend(args.iter().map(|s| (*s).to_string()));
        Some(SpeechToolCommand {
            program: PathBuf::from("sh"),
            args: a,
        })
    });
    let cancel_handle = mgr.cancel_handle();
    let mut killed = false;
    let res = mgr
        .install("whisper:turbo", |state| {
            if !killed && *state == SpeechModelState::Downloading(0.25) {
                killed = true;
                let h = cancel_handle.clone();
                std::thread::spawn(move || h.kill());
            }
        })
        .unwrap();
    assert_eq!(res, None);
    assert_eq!(mgr.working(), None);
    assert_eq!(
        mgr.flow.state("whisper:turbo"),
        SpeechModelState::Missing,
        "user cancellation via SpeechCancelHandle must leave model Missing, not Failed"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn speech_model_manager_runs_status_install_and_remove_against_fake_tool() {
    let dir = temp_test_dir("runner");
    let script_path = dir.join("fake-speech-tool.sh");
    fs::write(
        &script_path,
        "#!/bin/sh\n\
         case \"$1\" in\n\
           status) echo \"parakeet:v3 missing\"; echo \"whisper:small ready\";;\n\
           install) echo \"progress 0.4\"; echo \"progress 1.0\"; echo \"ready\";;\n\
           remove) if [ \"$2\" = \"whisper:small\" ]; then echo \"missing\"; exit 0; else echo \"error Access denied\"; exit 1; fi;;\n\
         esac\n",
    )
    .unwrap();

    let script_for_closure = script_path.clone();
    let mut mgr = SpeechModelManager::with_tool(move |args| {
        let mut a = vec![script_for_closure.to_string_lossy().into_owned()];
        a.extend(args.iter().map(|s| (*s).to_string()));
        Some(SpeechToolCommand {
            program: PathBuf::from("sh"),
            args: a,
        })
    });

    mgr.refresh().unwrap();
    assert!(mgr.available);
    assert!(!mgr.needs_runtime);
    assert_eq!(mgr.flow.state("parakeet:v3"), SpeechModelState::Missing);
    assert_eq!(mgr.flow.state("whisper:small"), SpeechModelState::Ready);

    let mut seen = Vec::new();
    let ready = mgr.install("parakeet:v3", |st| seen.push(st.clone())).unwrap();
    assert_eq!(ready.as_deref(), Some("parakeet:v3"));
    assert_eq!(mgr.flow.state("parakeet:v3"), SpeechModelState::Ready);
    assert!(seen.contains(&SpeechModelState::Downloading(0.4)));
    assert!(seen.contains(&SpeechModelState::Ready));

    assert!(mgr.remove("whisper:small").unwrap());
    assert_eq!(mgr.flow.state("whisper:small"), SpeechModelState::Missing);

    assert!(!mgr.remove("parakeet:v3").unwrap());
    assert_eq!(
        mgr.removal_errors.get("parakeet:v3").map(String::as_str),
        Some("Access denied")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn voice_config_stt_language_sync_fallback_and_disclosure_parity() {
    // VoiceConfig serve arguments & flag injection protection
    let mut vc = VoiceConfig {
        local: true,
        language: "fr".into(),
        model: "parakeet:v3".into(),
    };
    assert!(vc.voice_kept_local());
    assert_eq!(vc.serve_arguments(), ["--stt", "parakeet:v3", "--stt-language", "fr"]);

    vc.model = String::new();
    assert_eq!(vc.serve_arguments(), ["--stt", "whisper-local", "--stt-language", "fr"]);

    vc.language = "en --evil-flag".into();
    assert_eq!(vc.serve_arguments(), ["--stt", "whisper-local"]);

    // stt_language TOML config sync
    let base_toml = "provider = \"openai:gpt-6-luna\"\n\n[base_urls]\nollama = \"http://127.0.0.1:11434\"\n";
    let with_es = sync_stt_language_toml(base_toml, "es").unwrap();
    assert_eq!(parse_stt_language_toml(&with_es).as_deref(), Some("es"));
    assert!(with_es.find("stt_language = \"es\"").unwrap() < with_es.find("[base_urls]").unwrap());

    let updated_ja = sync_stt_language_toml(&with_es, "ja").unwrap();
    assert_eq!(parse_stt_language_toml(&updated_ja).as_deref(), Some("ja"));
    assert!(!updated_ja.contains("\"es\""));

    let cleared = sync_stt_language_toml(&updated_ja, "").unwrap();
    assert_eq!(parse_stt_language_toml(&cleared), None);
    assert!(sync_stt_language_toml(base_toml, "xx-invalid").is_err());

    // SpeechFallback order & cap
    assert_eq!(
        SpeechFallback::ORDER,
        [
            SpeechFallbackPath::Configured,
            SpeechFallbackPath::DownloadedLocal,
            SpeechFallbackPath::PlatformOnDevice,
            SpeechFallbackPath::SetUp,
        ]
    );
    assert_eq!(FALLBACK_MAX_BYTES, 5_760_000);
    assert_eq!(SpeechFallback::locale("de", "en-US"), "de");
    assert_eq!(SpeechFallback::locale("", "fr-FR"), "fr-FR");

    struct FakeRec {
        on_device: bool,
        allowed: bool,
    }
    impl OnDeviceRecognizer for FakeRec {
        fn supports_on_device(&self, _locale: &str) -> bool {
            self.on_device
        }
        fn authorize(&self) -> bool {
            self.allowed
        }
        fn transcribe(&self, pcm: &[u8], _locale: &str) -> Result<String, OnDeviceSpeechError> {
            if pcm.is_empty() {
                Err(OnDeviceSpeechError::NoAudio)
            } else {
                Ok("open notepad".into())
            }
        }
    }
    let ok_rec = FakeRec {
        on_device: true,
        allowed: true,
    };
    let cloud_only = FakeRec {
        on_device: false,
        allowed: true,
    };
    assert_eq!(
        SpeechFallback::choose(true, Some(&ok_rec), "en-US", true),
        SpeechFallbackChoice::PlatformOnDevice
    );
    assert_eq!(
        SpeechFallback::choose(true, Some(&cloud_only), "xx", true),
        SpeechFallbackChoice::SetUp
    );
    assert_eq!(
        SpeechFallback::choose(false, Some(&ok_rec), "en-US", true),
        SpeechFallbackChoice::SetUp
    );

    // TalkAudioBuffer single-use & end() stops keeping
    let talk = TalkAudioBuffer::new();
    talk.begin(true);
    talk.keep(&[1, 2, 3, 4]);
    talk.end();
    talk.keep(&[5, 6]); // ignored after end()
    assert_eq!(talk.take(), vec![1, 2, 3, 4]);
    assert!(talk.is_empty());

    // Disclosure & 4-branch live_refused_notice parity with LiveRefusedTests.swift
    assert!(speech_recognition_note("parakeet:v3").contains("Live mode stays off"));
    assert!(speech_recognition_note("parakeet:v3").contains("Your voice stays on this computer"));
    assert!(!speech_recognition_note("").contains("Live mode stays off"));
    assert!(on_device_speech_disclosure().contains("Nothing is sent"));
    assert!(first_run_voice_disclosure(&["OpenAI"], true).contains("Your voice stays on this computer."));
    assert!(!first_run_voice_disclosure(&["OpenAI"], false).contains("Your voice stays on this computer."));

    let n_model = live_refused_notice(LocalSpeechModel::named(Some("whisper:small")), false);
    assert_eq!(n_model.short, "Whisper Small is picked: Live is off");
    assert!(n_model.short.chars().count() <= 40);
    assert!(n_model.full.contains("Settings > Voice > Speech recognition"));
    assert!(!n_model.full.contains("Voice stays on this computer"));

    let n_both = live_refused_notice(LocalSpeechModel::named(Some("parakeet:v3")), true);
    assert_eq!(n_both.short, "Parakeet v3 is picked: Live is off");
    assert!(n_both.full.contains("Cloud") && n_both.full.contains("Voice stays on this computer"));

    let n_switch = live_refused_notice(None, true);
    assert!(n_switch.short.chars().count() <= 40);
    assert!(n_switch.full.contains("turn off Voice stays on this computer"));

    let n_brain = live_refused_notice(None, false);
    assert_eq!(n_brain.short, "The brain keeps voice local: Live is off");
    assert_eq!(n_brain.short.chars().count(), 40);
    assert!(n_brain.full.contains("--stt") && n_brain.full.contains("config.toml"));

    assert_eq!(fit_notice("Short line", 40), "Short line");
    assert!(fit_notice("A very long error message that exceeds forty characters cleanly", 40).ends_with('…'));
}

// ------------------------------------------------------------------ 7. Live duplex voice controller & barge-in flush

#[test]
fn live_providers_support_and_session_barge_in_flush() {
    // LiveProviders allowlist matches LiveProtocolTests.swift
    assert_eq!(LiveProviders::for_app(None), "gemini-live:gemini-live-1");
    assert_eq!(
        LiveProviders::for_app(Some("qwen:qwen3.8-omni-flash-realtime")),
        LiveProviders::APP_DEFAULT
    );
    assert_eq!(LiveProviders::for_app(Some("dashscope:x")), LiveProviders::APP_DEFAULT);
    assert_eq!(LiveProviders::for_app(Some("fake:fixture")), LiveProviders::APP_DEFAULT);
    assert_eq!(
        LiveProviders::for_app(Some("openai-realtime:gpt-realtime-2.1")),
        "openai-realtime:gpt-realtime-2.1"
    );
    assert_eq!(
        LiveProviders::for_app(Some("gemini-duplex:gemini-live-duplex-1")),
        "gemini-duplex:gemini-live-duplex-1"
    );
    assert_eq!(LiveProviders::company("gemini-live:gemini-live-1"), Some("Google"));
    assert_eq!(
        LiveProviders::company("openai-realtime:gpt-realtime-2.1"),
        Some("OpenAI")
    );

    // Capabilities advertisement
    assert_eq!(
        LiveSupport::capabilities(false, false, false),
        ["ax.query", "ax.elements", "live", "voice.out"]
    );
    assert_eq!(
        LiveSupport::capabilities(true, true, false),
        ["ax.query", "ax.elements", "live", "voice.out", "draw", "draw.visible"]
    );
    assert_eq!(
        LiveSupport::capabilities(true, true, true),
        ["ax.query", "ax.elements", "live", "voice.out", "draw"]
    );

    // Eligibility: local voice refusal happens BEFORE consent!
    let local_vc = VoiceConfig {
        local: false,
        language: String::new(),
        model: "whisper:small".into(),
    };
    assert!(matches!(
        LiveSupport::check_eligibility(&local_vc, None, Some("gemini-live:gemini-live-1"), false),
        LiveEligibility::RefusedLocalVoice(_)
    ));

    let cloud_vc = VoiceConfig::default();
    assert_eq!(
        LiveSupport::check_eligibility(&cloud_vc, Some(true), Some("gemini-live:gemini-live-1"), true),
        LiveEligibility::RefusedLocalVoice(live_refused_notice(None, false))
    );
    assert_eq!(
        LiveSupport::check_eligibility(&cloud_vc, Some(false), Some("openai-realtime:x"), false),
        LiveEligibility::NeedsConsent { company: "OpenAI" }
    );

    // Session lifecycle + opt-in speak_live + barge-in flush
    let sink = Arc::new(RecordingSink::default());
    let mut live = LiveSessionController::new(Arc::clone(&sink) as Arc<dyn PcmSink>);
    assert!(!live.speak_live()); // opt-in!

    // Needs consent first
    assert_eq!(
        live.request_start(&cloud_vc, Some(false), Some("gemini-live:gemini-4-live"), false),
        LiveStartDecision::NeedsConsent { company: "Google" }
    );
    assert!(live.wants_live());
    assert!(!live.is_active());

    // After consent, starts Live
    assert_eq!(
        live.request_start(&cloud_vc, Some(false), Some("gemini-live:gemini-4-live"), true),
        LiveStartDecision::Start(LiveStart {
            provider: Some("gemini-live:gemini-4-live".into()),
            speak: Some(false),
        })
    );
    assert!(live.is_active());
    assert_eq!(live.detail(), Some("Starting"));

    // Outgoing audio_in frames carry kind=2 and monotonic seq
    let f1 = live.encode_audio_in(1.25, &[1, 0, 2, 0]).unwrap();
    let f2 = live.encode_audio_in(1.29, &[3, 0, 4, 0]).unwrap();
    let (k1, _, seq1, p1) = media::decode(&f1).unwrap();
    let (k2, _, seq2, _) = media::decode(&f2).unwrap();
    assert_eq!((k1, seq1, p1), (MediaKind::AudioIn, 1, &[1u8, 0, 2, 0][..]));
    assert_eq!((k2, seq2), (MediaKind::AudioIn, 2));

    // Incoming voice_out (kind=3) dropped while speak_live is false, played when true
    let voice_frame = media::encode(MediaKind::VoiceOut, 2.0, 1, &[0x10, 0x00, 0x20, 0x00]);
    assert!(!live.handle_media_frame(&voice_frame).unwrap());
    assert_eq!(sink.total_bytes(), 0);

    live.set_speak_live(true);
    assert!(live.handle_media_frame(&voice_frame).unwrap());
    assert_eq!(sink.total_bytes(), 4);

    // live.state updates formatted detail
    let st_eff = live.handle_live_state(
        &LiveState {
            on: true,
            provider: Some("gemini-live:gemini-4-live".into()),
            fps: Some(2.0),
            audio_rate: Some(24_000),
            error: None,
        },
        true,
    );
    assert_eq!(st_eff.overlay_state, PillState::Listening);
    assert_eq!(st_eff.detail.as_deref(), Some("gemini-4-live · 2 fps"));
    assert!(!st_eff.stop_microphone);

    // live.transcript distinguishes user vs agent
    assert_eq!(
        live.handle_live_transcript(&LiveTranscript {
            role: Speaker::User,
            text: "open calc".into(),
            is_final: Some(false),
        }),
        LiveTranscriptEffect::UserTranscript {
            text: "open calc".into(),
            is_final: false,
        }
    );
    assert_eq!(
        live.handle_live_transcript(&LiveTranscript {
            role: Speaker::Agent,
            text: "Opening Calculator".into(),
            is_final: Some(true),
        }),
        LiveTranscriptEffect::AgentReply {
            text: "Opening Calculator".into(),
            is_final: true,
        }
    );

    // BARGE-IN: live.activity { interrupted: true } flushes VoicePlayer immediately!
    let flushes_before = sink.flushes();
    let act = live.handle_live_activity(
        &LiveActivity {
            who: Speaker::Agent,
            active: false,
            interrupted: Some(true),
        },
        false,
    );
    assert!(act.flushed_voice);
    assert_eq!(sink.flushes(), flushes_before + 1);

    // Turning speak_live off mid-session flushes immediately
    live.set_speak_live(false);
    assert_eq!(sink.flushes(), flushes_before + 2);

    // Reconnect: restarts Live when voice stays cloud, ends Live if brain reports voice_local
    assert_eq!(
        live.on_reconnect(&cloud_vc, Some(false), None),
        ReconnectLiveAction::Restart(LiveStart {
            provider: Some("gemini-live:gemini-4-live".into()),
            speak: Some(false),
        })
    );
    assert_eq!(
        live.on_reconnect(&cloud_vc, Some(true), None),
        ReconnectLiveAction::EndBecauseVoiceLocal
    );
    assert!(!live.is_active());

    // Esc-twice / Stop flushes and prevents further audio encoding or playback
    let _ = live.request_start(&cloud_vc, Some(false), None, true);
    live.set_speak_live(true);
    let flushes_stop = sink.flushes();
    assert!(live.on_stop());
    assert!(live.is_stopped());
    assert!(!live.is_active());
    assert_eq!(sink.flushes(), flushes_stop + 1);
    assert!(live.encode_audio_in(3.0, &[0, 0]).is_none());
    assert!(!live.handle_media_frame(&voice_frame).unwrap());
}
