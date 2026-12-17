//! Spoken replies (TTS): Windows SAPI5 (`System`), OpenAI streamed PCM
//! (`OpenAi`, `gpt-4o-mini-tts`), and `Off`, with instant cancellation on
//! Stop, Esc twice, or a new Push-to-Talk press.
//!
//! 1:1 OS-neutral port of macOS `Speech.swift`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::audio::mic::PcmSink;

/// OpenAI TTS endpoint.
pub const OPENAI_TTS_ENDPOINT: &str = "https://api.openai.com/v1/audio/speech";
/// OpenAI TTS model name.
pub const OPENAI_TTS_MODEL: &str = "gpt-4o-mini-tts";
/// 100 ms of 24 kHz mono PCM16LE (2400 samples * 2 bytes).
pub const OPENAI_TTS_CHUNK_BYTES: usize = 4_800;
/// HTTP request timeout in seconds.
pub const OPENAI_TTS_TIMEOUT_SECS: u64 = 20;
/// Maximum Unicode characters per TTS request.
pub const OPENAI_TTS_MAX_CHARS: usize = 4_000;
/// Default OpenAI voice when none or an unknown voice is configured.
pub const DEFAULT_CLOUD_VOICE: &str = "alloy";
/// Exact 9 OpenAI voices (matches macOS `SpeechSettings.cloudVoices`).
pub const CLOUD_VOICES: [&str; 9] = [
    "alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer",
];

/// Spoken reply engine choice in Settings > Voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechEngineKind {
    /// Spoken replies disabled.
    Off,
    /// On-device OS voice (Windows SAPI5 / OneCore `ISpVoice`).
    System,
    /// Cloud OpenAI streaming PCM (`gpt-4o-mini-tts`).
    OpenAi,
}

/// User spoken-reply preferences from Settings > Voice.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechSettings {
    /// Spoken replies are opt-in (`false` by default).
    pub enabled: bool,
    pub engine: SpeechEngineKind,
    /// System voice ID (`None` = system default) or OpenAI voice name.
    pub voice: Option<String>,
    /// Normalized speed slider in `0.0..=1.0` (`0.5` = normal 1.0x speed).
    pub rate: f64,
}

impl Default for SpeechSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            engine: SpeechEngineKind::System,
            voice: None,
            rate: 0.5,
        }
    }
}

impl SpeechSettings {
    /// Whether spoken replies are currently active.
    pub fn is_active(&self) -> bool {
        self.enabled && self.engine != SpeechEngineKind::Off
    }

    /// Resolve a valid cloud voice name, defaulting to `"alloy"`.
    pub fn resolved_cloud_voice(&self) -> &'static str {
        let Some(v) = self.voice.as_deref() else {
            return DEFAULT_CLOUD_VOICE;
        };
        CLOUD_VOICES
            .iter()
            .copied()
            .find(|&known| known == v)
            .unwrap_or(DEFAULT_CLOUD_VOICE)
    }
}

/// Information about an installed system voice for Settings > Voice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemVoiceInfo {
    pub id: String,
    pub name: String,
    pub language: String,
}

impl SystemVoiceInfo {
    /// Display string matching macOS `"Name (language)"` (or `"Name"` if language is empty).
    pub fn display_name(&self) -> String {
        if self.language.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.language)
        }
    }
}

/// Exact OpenAI TTS speed formula from macOS `Speech.swift`:
/// `round(2^((clamp(rate, 0, 1) - 0.5) * 2), 2)`, clamped to OpenAI's `[0.25, 4.0]`.
///
/// - `rate = 0.0` -> `0.50`
/// - `rate = 0.5` -> `1.00`
/// - `rate = 1.0` -> `2.00`
pub fn openai_speed(rate: f64) -> f64 {
    let clamped = if rate.is_finite() { rate.clamp(0.0, 1.0) } else { 0.5 };
    let raw = 2.0_f64.powf((clamped - 0.5) * 2.0);
    let rounded = (raw * 100.0).round() / 100.0;
    rounded.clamp(0.25, 4.0)
}

/// Map normalized `rate` (`0.0..=1.0`, `0.5` normal) to Windows SAPI5 `ISpVoice::SetRate`
/// adjustment (`-10..=10`, where `0` is normal).
pub fn sapi_rate(rate: f64) -> i32 {
    let clamped = if rate.is_finite() { rate.clamp(0.0, 1.0) } else { 0.5 };
    (((clamped - 0.5) * 20.0).round() as i32).clamp(-10, 10)
}

/// Trim and validate one spoken utterance, returning `None` for blank text.
pub fn normalize_utterance(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

/// Abstract TTS backend (`System` SAPI5 or `OpenAi` streaming).
pub trait SpeechEngine: Send + Sync {
    fn name(&self) -> &'static str;
    /// Queue one line; lines play in order.
    fn speak(&self, text: &str);
    /// Stop speaking immediately and drop everything queued.
    fn stop(&self);
}

/// Outgoing OpenAI TTS HTTP request parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenAiTtsRequest {
    pub endpoint: &'static str,
    pub timeout_secs: u64,
    pub api_key: String,
    pub model: &'static str,
    pub voice: String,
    pub input: String,
    pub speed: f64,
    pub body_json: String,
}

impl OpenAiTtsRequest {
    /// Build a validated OpenAI TTS request for `text` (capped at 4000 chars).
    pub fn build(api_key: &str, voice: &str, rate: f64, text: &str) -> Option<Self> {
        let trimmed = normalize_utterance(text)?;
        let input: String = trimmed.chars().take(OPENAI_TTS_MAX_CHARS).collect();
        let resolved_voice = CLOUD_VOICES
            .iter()
            .copied()
            .find(|&known| known == voice)
            .unwrap_or(DEFAULT_CLOUD_VOICE)
            .to_string();
        let speed = openai_speed(rate);
        let speed_str = format_json_speed(speed);
        // Sorted keys matching macOS `JSONSerialization(..., options: [.sortedKeys])`.
        let body_json = format!(
            "{{\"input\":{},\"model\":{},\"response_format\":\"pcm\",\"speed\":{},\"voice\":{}}}",
            json_string(&input),
            json_string(OPENAI_TTS_MODEL),
            speed_str,
            json_string(&resolved_voice),
        );
        Some(Self {
            endpoint: OPENAI_TTS_ENDPOINT,
            timeout_secs: OPENAI_TTS_TIMEOUT_SECS,
            api_key: api_key.to_string(),
            model: OPENAI_TTS_MODEL,
            voice: resolved_voice,
            input,
            speed,
            body_json,
        })
    }

    /// Authorization header value (`Bearer <key>`).
    pub fn authorization_header(&self) -> String {
        format!("Bearer {}", self.api_key)
    }
}

/// Plain-words OpenAI TTS transport failure (never embeds the API key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsFetchError {
    /// Non-2xx HTTP status code.
    Status(u16),
    /// Network or OS transport error code/summary.
    Network(String),
    /// Cancelled before completion.
    Cancelled,
}

impl TtsFetchError {
    /// Plain-words description for the client log (never includes any key).
    pub fn describe(&self) -> String {
        match self {
            TtsFetchError::Status(code) => format!("HTTP {code}"),
            TtsFetchError::Network(detail) => {
                if detail.is_empty() {
                    "network error".into()
                } else {
                    format!("network error ({detail})")
                }
            }
            TtsFetchError::Cancelled => "cancelled".into(),
        }
    }
}

/// Cooperative + active-abort cancellation token for an in-flight TTS request.
///
/// Calling [`Self::cancel`] flips the atomic flag AND invokes every registered
/// abort hook (e.g. closing an active WinHTTP `HINTERNET` request handle)
/// exactly once so blocking network I/O wakes immediately rather than stalling
/// up to the 20 s HTTP timeout.
#[derive(Default)]
pub struct CancelToken {
    cancelled: AtomicBool,
    hooks: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Register a one-shot abort hook invoked when [`Self::cancel`] is called.
    /// If already cancelled, the hook executes immediately.
    pub fn on_cancel<F>(&self, hook: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let mut hooks = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::Acquire) {
            drop(hooks);
            hook();
        } else {
            hooks.push(Box::new(hook));
        }
    }

    /// Mark cancelled and run every registered abort hook once (outside the lock).
    pub fn cancel(&self) {
        let to_run = {
            let mut hooks = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            self.cancelled.store(true, Ordering::Release);
            std::mem::take(&mut *hooks)
        };
        for hook in to_run {
            hook();
        }
    }
}

/// Streaming HTTP transport for OpenAI TTS.
///
/// The real Windows backend (`win::tts::WinHttpTtsTransport`) streams from
/// `api.openai.com` via `winhttp.dll` and hooks `cancel.on_cancel(...)` to
/// close the active `HINTERNET` request handle immediately on Stop / PTT / Drop.
/// Tests inject a deterministic fake.
pub trait OpenAiTtsTransport: Send + Sync {
    /// Stream response PCM bytes for `request`. Must stop promptly if `cancel`
    /// is triggered or `on_bytes` returns `false`.
    fn stream(
        &self,
        request: &OpenAiTtsRequest,
        cancel: &Arc<CancelToken>,
        on_bytes: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), TtsFetchError>;
}

/// Optional plain-words error logger (never passed the API key).
pub type TtsErrorCallback = Arc<dyn Fn(String) + Send + Sync>;

struct QueueState {
    queue: VecDeque<String>,
    active_cancel: Option<Arc<CancelToken>>,
    working: bool,
    shutdown: bool,
}

struct OpenAiInner {
    api_key: String,
    voice: String,
    rate: f64,
    sink: Arc<dyn PcmSink>,
    transport: Arc<dyn OpenAiTtsTransport>,
    fallback: Option<Arc<dyn SpeechEngine>>,
    on_error: Mutex<Option<TtsErrorCallback>>,
    generation: AtomicU64,
    state: Mutex<QueueState>,
    condvar: Condvar,
}

/// Streamed OpenAI TTS (`gpt-4o-mini-tts`) backed by a 24 kHz mono PCM16 sink
/// and an optional on-device fallback engine.
///
/// Lines play sequentially in FIFO order. Audio starts playing as soon as the
/// first 100 ms (`4800` byte) chunk arrives. If an error occurs **before** the
/// first chunk has started playing, the line falls back to `fallback`.
/// `stop()` increments the atomic generation, cancels the in-flight request,
/// clears queued lines, flushes the PCM sink, and stops the fallback immediately.
pub struct OpenAiSpeech {
    inner: Arc<OpenAiInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl OpenAiSpeech {
    pub fn new(
        api_key: impl Into<String>,
        voice: impl Into<String>,
        rate: f64,
        sink: Arc<dyn PcmSink>,
        transport: Arc<dyn OpenAiTtsTransport>,
        fallback: Option<Arc<dyn SpeechEngine>>,
    ) -> Self {
        let voice_in = voice.into();
        let resolved_voice = CLOUD_VOICES
            .iter()
            .copied()
            .find(|&known| known == voice_in)
            .unwrap_or(DEFAULT_CLOUD_VOICE)
            .to_string();
        let inner = Arc::new(OpenAiInner {
            api_key: api_key.into(),
            voice: resolved_voice,
            rate,
            sink,
            transport,
            fallback,
            on_error: Mutex::new(None),
            generation: AtomicU64::new(0),
            state: Mutex::new(QueueState {
                queue: VecDeque::new(),
                active_cancel: None,
                working: false,
                shutdown: false,
            }),
            condvar: Condvar::new(),
        });
        let worker_inner = Arc::clone(&inner);
        let handle = std::thread::Builder::new()
            .name("freefall-openai-tts".into())
            .spawn(move || drain_loop(worker_inner))
            .ok();
        Self {
            inner,
            worker: Mutex::new(handle),
        }
    }

    pub fn set_on_error(&self, cb: Option<TtsErrorCallback>) {
        *self.inner.on_error.lock().unwrap_or_else(|e| e.into_inner()) = cb;
    }

    pub fn speed(&self) -> f64 {
        openai_speed(self.inner.rate)
    }

    pub fn voice(&self) -> &str {
        &self.inner.voice
    }

    /// Build a request for `text` using this engine's settings.
    pub fn request_for(&self, text: &str) -> Option<OpenAiTtsRequest> {
        OpenAiTtsRequest::build(&self.inner.api_key, &self.inner.voice, self.inner.rate, text)
    }

    /// Wait until all queued and in-flight speech finishes (or `timeout` elapses).
    /// Useful for deterministic tests without sleeps.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        while st.working || !st.queue.is_empty() {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, res) = self
                .inner
                .condvar
                .wait_timeout(st, remaining)
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
            if res.timed_out() && (st.working || !st.queue.is_empty()) {
                return false;
            }
        }
        true
    }
}

impl SpeechEngine for OpenAiSpeech {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn speak(&self, text: &str) {
        let Some(trimmed) = normalize_utterance(text) else {
            return;
        };
        let capped: String = trimmed.chars().take(OPENAI_TTS_MAX_CHARS).collect();
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return;
        }
        st.queue.push_back(capped);
        self.inner.condvar.notify_all();
    }

    fn stop(&self) {
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
        let active_cancel = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.queue.clear();
            let cancel = st.active_cancel.clone();
            self.inner.condvar.notify_all();
            cancel
        };
        if let Some(cancel) = active_cancel {
            cancel.cancel();
        }
        self.inner.sink.flush();
        if let Some(fb) = &self.inner.fallback {
            fb.stop();
        }
    }
}

impl Drop for OpenAiSpeech {
    fn drop(&mut self) {
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
        let active_cancel = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            st.queue.clear();
            let cancel = st.active_cancel.clone();
            self.inner.condvar.notify_all();
            cancel
        };
        if let Some(cancel) = active_cancel {
            cancel.cancel();
        }
        self.inner.sink.flush();
        if let Some(fb) = &self.inner.fallback {
            fb.stop();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn drain_loop(inner: Arc<OpenAiInner>) {
    loop {
        let (text, generation, cancel) = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            while st.queue.is_empty() && !st.shutdown {
                st.working = false;
                st.active_cancel = None;
                inner.condvar.notify_all();
                st = inner.condvar.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if st.shutdown {
                st.working = false;
                st.active_cancel = None;
                inner.condvar.notify_all();
                return;
            }
            let text = st.queue.pop_front().expect("queue non-empty");
            let generation = inner.generation.load(Ordering::Acquire);
            let cancel = Arc::new(CancelToken::new());
            st.working = true;
            st.active_cancel = Some(Arc::clone(&cancel));
            (text, generation, cancel)
        };

        let Some(req) = OpenAiTtsRequest::build(&inner.api_key, &inner.voice, inner.rate, &text) else {
            continue;
        };

        let mut pending: Vec<u8> = Vec::with_capacity(OPENAI_TTS_CHUNK_BYTES * 2);
        let mut played = false;
        let is_current = || inner.generation.load(Ordering::Acquire) == generation && !cancel.is_cancelled();

        let result = inner.transport.stream(&req, &cancel, &mut |bytes| {
            if !is_current() {
                return false;
            }
            pending.extend_from_slice(bytes);
            while pending.len() >= OPENAI_TTS_CHUNK_BYTES {
                if !is_current() {
                    return false;
                }
                let chunk: Vec<u8> = pending.drain(..OPENAI_TTS_CHUNK_BYTES).collect();
                inner.sink.play(&chunk);
                played = true;
            }
            is_current()
        });

        match result {
            Ok(()) => {
                if is_current() {
                    let even = pending.len() - (pending.len() % 2);
                    if even > 0 {
                        inner.sink.play(&pending[..even]);
                    }
                }
            }
            Err(TtsFetchError::Cancelled) => {}
            Err(err) => {
                if is_current() {
                    let msg = format!("cloud voice failed: {}; using the on-device voice", err.describe());
                    if let Some(cb) = inner.on_error.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                        cb(msg);
                    }
                    // Only fall back when no audio has started playing for this line.
                    if !played && let Some(fb) = &inner.fallback {
                        fb.speak(&text);
                    }
                }
            }
        }

        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_cancel = None;
        if st.queue.is_empty() {
            st.working = false;
            inner.condvar.notify_all();
        }
    }
}

/// Top-level spoken-replies controller supporting `System`, `OpenAi`, and `Off`,
/// with instant cancellation on Stop, Esc twice, or Push-to-Talk press.
pub struct SpokenRepliesController {
    settings: SpeechSettings,
    engine: Option<Arc<dyn SpeechEngine>>,
}

impl Default for SpokenRepliesController {
    fn default() -> Self {
        Self::new()
    }
}

impl SpokenRepliesController {
    pub fn new() -> Self {
        Self {
            settings: SpeechSettings::default(),
            engine: None,
        }
    }

    pub fn settings(&self) -> &SpeechSettings {
        &self.settings
    }

    pub fn active_engine_name(&self) -> Option<&'static str> {
        self.engine.as_ref().map(|e| e.name())
    }

    /// Reconfigure the spoken-reply engine, stopping any previous engine first.
    ///
    /// Matches macOS `Speech.make(_:openAIKey:)`:
    /// - Off or `!enabled` -> `None`.
    /// - `OpenAi` with non-empty key -> OpenAI streaming engine with `System` fallback.
    /// - `OpenAi` without key -> `System` voice (with default system voice).
    /// - `System` -> `System` voice (with configured voice ID).
    pub fn configure<FSys, FCloud>(
        &mut self,
        settings: SpeechSettings,
        open_ai_key: Option<&str>,
        make_system: FSys,
        make_openai: FCloud,
    ) where
        FSys: FnOnce(Option<&str>, f64) -> Arc<dyn SpeechEngine>,
        FCloud: FnOnce(&str, &str, f64, Arc<dyn SpeechEngine>) -> Arc<dyn SpeechEngine>,
    {
        self.stop();
        self.settings = settings.clone();
        if !settings.is_active() {
            self.engine = None;
            return;
        }
        let sys_voice = if settings.engine == SpeechEngineKind::System {
            settings.voice.as_deref()
        } else {
            None
        };
        let local = make_system(sys_voice, settings.rate);
        if settings.engine == SpeechEngineKind::OpenAi
            && let Some(key) = open_ai_key.map(str::trim).filter(|k| !k.is_empty())
        {
            let voice = settings.resolved_cloud_voice();
            self.engine = Some(make_openai(key, voice, settings.rate, local));
            return;
        }
        self.engine = Some(local);
    }

    /// Speak a `say` event from the brain.
    ///
    /// Only speaks when voice is enabled, Live mode is off (Live carries its
    /// own audio stream), and the session is not stopped.
    pub fn speak_say(&self, text: &str, live_active: bool, stopped: bool) -> bool {
        if live_active || stopped {
            return false;
        }
        let Some(engine) = &self.engine else {
            return false;
        };
        if normalize_utterance(text).is_none() {
            return false;
        }
        engine.speak(text);
        true
    }

    /// Stop speaking immediately and drop all queued lines.
    pub fn stop(&self) {
        if let Some(engine) = &self.engine {
            engine.stop();
        }
    }

    /// Instant cancellation when the user clicks Stop.
    pub fn cancel_on_stop(&self) {
        self.stop();
    }

    /// Instant cancellation on Esc / Esc twice.
    pub fn cancel_on_escape_twice(&self) {
        self.stop();
    }

    /// Instant cancellation when the user presses the Push-to-Talk shortcut.
    pub fn cancel_on_ptt_press(&self) {
        self.stop();
    }
}

fn format_json_speed(speed: f64) -> String {
    let s = format!("{speed:.2}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() { "1".into() } else { trimmed.into() }
}

/// Minimal RFC 8259 JSON string escaping (avoids adding `serde_json` to Cargo.lock).
pub(crate) fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
