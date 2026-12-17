//! Microphone device selection, OS-neutral capture pipeline, and PTT/Live-only
//! microphone open lifecycle guard.
//!
//! 1:1 port of macOS `AudioInputDevice`, `MicrophoneChoice`, `AudioInputListing`,
//! `MicrophoneStreaming`, `PCMSink`, and the PTT/Live mic guard in `AppState.swift`.
//!
//! **Privacy invariant:** enumerating devices ([`AudioInputListing::input_devices`])
//! NEVER opens an audio capture stream. A capture stream is opened strictly while
//! Push-to-Talk is held or Live mode is active, and closed immediately on release
//! so Windows extinguishes its microphone privacy indicator.

use std::sync::{Arc, Mutex};

use crate::audio::pcm::{
    AudioLevel, CaptureKind, InputFormat, ListeningWatchdog, PcmChunker, PcmConverter, PillState, WatchAction,
};

/// One audio input device. Listing devices never opens a microphone stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInputDevice {
    /// Platform numeric device index (e.g. `waveIn` index or enumeration ordinal).
    pub id: u32,
    /// Stable device identifier (WASAPI endpoint ID on Windows).
    pub uid: String,
    /// Human-readable name displayed in Settings > Voice.
    pub name: String,
}

impl AudioInputDevice {
    pub fn new(id: u32, uid: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id,
            uid: uid.into(),
            name: name.into(),
        }
    }
}

/// Compose a Windows audio endpoint display name from MMDevices registry
/// properties (`PKEY_Device_FriendlyName` `,14`, `PKEY_Device_DeviceDesc` `,2`,
/// and `PKEY_DeviceInterface_FriendlyName` `{b3f8fa53-...},6`).
///
/// Prefers `,14` when present; otherwise combines `"{desc} ({iface})"` so
/// multiple `"Microphone"` endpoints remain distinguishable.
pub fn compose_endpoint_friendly_name(
    friendly: Option<&str>,
    desc: Option<&str>,
    iface: Option<&str>,
) -> Option<String> {
    if let Some(f) = friendly.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(f.to_string());
    }
    let desc = desc.map(str::trim).filter(|s| !s.is_empty());
    let iface = iface.map(str::trim).filter(|s| !s.is_empty());
    match (desc, iface) {
        (Some(d), Some(i)) if d.eq_ignore_ascii_case(i) => Some(d.to_string()),
        (Some(d), Some(i)) => Some(format!("{d} ({i})")),
        (Some(d), None) => Some(d.to_string()),
        (None, Some(i)) => Some(i.to_string()),
        (None, None) => None,
    }
}

/// Resolves a saved microphone UID against the currently connected devices.
pub struct MicrophoneChoice;

impl MicrophoneChoice {
    /// Label shown in Settings when no specific microphone is selected.
    pub const SYSTEM_DEFAULT_LABEL: &str = "System default";
    /// Label shown in Settings when the saved microphone is disconnected.
    pub const DISCONNECTED_LABEL: &str = "Not connected, using the system default";

    /// The device to open: the saved one when it is connected, else `None`
    /// (system default).
    pub fn resolve<'a>(uid: Option<&str>, devices: &'a [AudioInputDevice]) -> Option<&'a AudioInputDevice> {
        let wanted = uid?.trim();
        if wanted.is_empty() {
            return None;
        }
        devices.iter().find(|d| d.uid == wanted)
    }

    /// What Settings > Voice shows for the saved microphone choice.
    pub fn label(uid: Option<&str>, devices: &[AudioInputDevice]) -> String {
        let Some(wanted) = uid.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::SYSTEM_DEFAULT_LABEL.into();
        };
        match Self::resolve(Some(wanted), devices) {
            Some(dev) => dev.name.clone(),
            None => Self::DISCONNECTED_LABEL.into(),
        }
    }
}

/// Lists available audio capture devices without opening any capture stream.
pub trait AudioInputListing: Send + Sync {
    fn input_devices(&self) -> Vec<AudioInputDevice>;
}

/// Callback receiving 24 kHz mono little-endian PCM16 chunks.
pub type ChunkCallback = Arc<dyn Fn(Vec<u8>) + Send + Sync>;
/// Callback receiving normalized RMS dBFS meter levels in `0.0..=1.0`.
pub type LevelCallback = Arc<dyn Fn(f64) + Send + Sync>;

/// Abstract microphone capture stream.
///
/// The real Windows implementation (`win::audio::WasapiMicStreamer`) opens a
/// WASAPI capture client only on `start()` and closes/drops it immediately on
/// `stop()`. Tests substitute a fake that records starts/stops and feeds
/// synthetic PCM.
pub trait MicrophoneStream: Send {
    /// Target device UID to open on the next `start()` (`None` = system default).
    fn set_device_uid(&mut self, uid: Option<String>);
    /// Install callbacks for outgoing 24 kHz PCM16 chunks and meter levels.
    fn set_callbacks(&mut self, on_chunk: Option<ChunkCallback>, on_level: Option<LevelCallback>);
    /// Open the capture device and begin delivering PCM chunks.
    fn start(&mut self) -> Result<(), String>;
    /// Stop capture, close the OS audio handle immediately, and flush any tail.
    fn stop(&mut self);
    /// Whether the capture stream is currently open.
    fn is_running(&self) -> bool;
}

/// Sink for 24 kHz mono PCM16 little-endian voice audio playback.
///
/// Shared by Live duplex voice (`voice_out` kind 3) and streamed OpenAI TTS.
/// `flush()` must drop queued audio immediately (barge-in, Esc, Stop).
pub trait PcmSink: Send + Sync {
    fn play(&self, pcm_le_24k_mono: &[u8]);
    fn flush(&self);
    fn stop(&self);
}

/// OS-neutral microphone processing pipeline: converts raw capture buffers
/// (arbitrary rate, format, mono/stereo/discrete multi-channel) to 24 kHz mono
/// PCM16LE, computes the RMS dBFS meter level, and chunks into 20–40 ms frames.
pub struct MicPipeline {
    converter: Option<PcmConverter>,
    chunker: PcmChunker,
    on_chunk: Option<ChunkCallback>,
    on_level: Option<LevelCallback>,
}

impl Default for MicPipeline {
    fn default() -> Self {
        Self::new(PcmChunker::default())
    }
}

impl MicPipeline {
    pub fn new(chunker: PcmChunker) -> Self {
        Self {
            converter: None,
            chunker,
            on_chunk: None,
            on_level: None,
        }
    }

    pub fn set_callbacks(&mut self, on_chunk: Option<ChunkCallback>, on_level: Option<LevelCallback>) {
        self.on_chunk = on_chunk;
        self.on_level = on_level;
    }

    /// Feed interleaved raw bytes in `format`. Silent buffers still produce
    /// level `0.0` and PCM chunks so the watchdog distinguishes quiet rooms
    /// from dead devices.
    pub fn handle_bytes(&mut self, format: InputFormat, bytes: &[u8]) -> Result<(), String> {
        self.ensure_converter(format)?;
        let samples = self
            .converter
            .as_mut()
            .expect("converter initialized")
            .convert_bytes(bytes);
        self.emit_samples(&samples);
        Ok(())
    }

    /// Feed interleaved `f32` samples (useful for synthetic tests).
    pub fn handle_f32(&mut self, format: InputFormat, samples: &[f32]) -> Result<(), String> {
        self.ensure_converter(format)?;
        let out = self
            .converter
            .as_mut()
            .expect("converter initialized")
            .convert_f32(samples);
        self.emit_samples(&out);
        Ok(())
    }

    /// Feed planar `f32` channels (useful for discrete multi-channel tests).
    pub fn handle_planar_f32(&mut self, format: InputFormat, planes: &[&[f32]]) -> Result<(), String> {
        self.ensure_converter(format)?;
        let out = self
            .converter
            .as_mut()
            .expect("converter initialized")
            .convert_planar_f32(planes);
        self.emit_samples(&out);
        Ok(())
    }

    /// Flush remaining resampler tail and partial chunker buffer on stop.
    pub fn flush(&mut self) {
        if let Some(conv) = &mut self.converter {
            let tail = conv.flush();
            if !tail.is_empty() {
                for chunk in self.chunker.push(&tail) {
                    if let Some(cb) = &self.on_chunk {
                        cb(chunk);
                    }
                }
            }
        }
        if let Some(last) = self.chunker.flush()
            && let Some(cb) = &self.on_chunk
        {
            cb(last);
        }
        self.converter = None;
    }

    /// Discard internal buffers without emitting.
    pub fn reset(&mut self) {
        self.converter = None;
        self.chunker.reset();
    }

    fn ensure_converter(&mut self, format: InputFormat) -> Result<(), String> {
        let needs_new = self.converter.as_ref().is_none_or(|c| c.input_format() != format);
        if needs_new {
            self.converter = Some(PcmConverter::new(format)?);
        }
        Ok(())
    }

    fn emit_samples(&mut self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        if let Some(cb) = &self.on_level {
            cb(AudioLevel::level(samples));
        }
        for chunk in self.chunker.push(samples) {
            if let Some(cb) = &self.on_chunk {
                cb(chunk);
            }
        }
    }
}

/// High-level microphone activity state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicActivity {
    /// Capture stream closed (Windows mic privacy icon is off).
    Closed,
    /// Capture stream open because Push-to-Talk is currently held.
    PushToTalk,
    /// Capture stream open because Live duplex mode is currently active.
    Live,
}

/// Windows microphone permission state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicrophonePermissionState {
    NotDetermined,
    Allowed,
    Denied,
    Restricted,
}

impl MicrophonePermissionState {
    /// Plain-English Windows remediation when microphone capture is denied.
    pub const SETTINGS_REMEDY: &'static str =
        "Open Windows Settings > Privacy & security > Microphone and allow desktop apps to access your microphone.";
}

/// PTT-only / Live-only microphone lifecycle controller.
///
/// Enforces:
/// - Enumerating devices never starts the stream.
/// - Capture opens ONLY inside `start_ptt` or `start_live`.
/// - Capture closes IMMEDIATELY on `stop_ptt`, `stop_live`, 12 s stall stop, or `Drop`.
/// - Late callbacks from earlier capture runs are rejected via generation guard.
pub struct MicController<S: MicrophoneStream, L: AudioInputListing> {
    stream: S,
    listing: L,
    saved_uid: Option<String>,
    activity: MicActivity,
    watchdog: Arc<Mutex<ListeningWatchdog>>,
}

impl<S: MicrophoneStream, L: AudioInputListing> MicController<S, L> {
    pub fn new(stream: S, listing: L) -> Self {
        Self {
            stream,
            listing,
            saved_uid: None,
            activity: MicActivity::Closed,
            watchdog: Arc::new(Mutex::new(ListeningWatchdog::default())),
        }
    }

    pub fn activity(&self) -> MicActivity {
        self.activity
    }

    pub fn is_open(&self) -> bool {
        self.stream.is_running()
    }

    pub fn stream(&self) -> &S {
        &self.stream
    }

    pub fn stream_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    pub fn saved_uid(&self) -> Option<&str> {
        self.saved_uid.as_deref()
    }

    pub fn set_saved_uid(&mut self, uid: Option<String>) {
        self.saved_uid = uid.and_then(|u| {
            let trimmed = u.trim().to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        });
    }

    /// List available microphones without opening any capture stream.
    pub fn list_devices(&self) -> Vec<AudioInputDevice> {
        self.listing.input_devices()
    }

    /// Human-readable label for the currently saved microphone choice.
    pub fn chosen_label(&self) -> String {
        let devices = self.listing.input_devices();
        MicrophoneChoice::label(self.saved_uid.as_deref(), &devices)
    }

    /// Resolve the saved UID to a connected device UID (or `None` for system default).
    pub fn resolve_device_uid(&self) -> Option<String> {
        let uid = self.saved_uid.as_deref()?;
        let devices = self.listing.input_devices();
        MicrophoneChoice::resolve(Some(uid), &devices).map(|d| d.uid.clone())
    }

    /// Open the microphone strictly for a Push-to-Talk hold.
    /// Returns the capture-run generation token on success.
    pub fn start_ptt(
        &mut self,
        now: f64,
        on_chunk: ChunkCallback,
        on_level: Option<LevelCallback>,
    ) -> Result<u64, String> {
        if self.activity != MicActivity::Closed {
            return Err("microphone is already active".into());
        }
        self.start_capture(CaptureKind::PushToTalk, now, on_chunk, on_level)
    }

    /// Open the microphone strictly for an active Live duplex session.
    /// If Push-to-Talk was held, it stops PTT cleanly before opening Live.
    pub fn start_live(
        &mut self,
        now: f64,
        on_chunk: ChunkCallback,
        on_level: Option<LevelCallback>,
    ) -> Result<u64, String> {
        if self.activity == MicActivity::PushToTalk {
            self.stop_ptt();
        }
        if self.activity == MicActivity::Live {
            let guard = self.watchdog.lock().unwrap_or_else(|e| e.into_inner());
            return Ok(guard.generation());
        }
        self.start_capture(CaptureKind::Live, now, on_chunk, on_level)
    }

    /// Release Push-to-Talk: immediately closes the microphone stream.
    pub fn stop_ptt(&mut self) {
        if self.activity != MicActivity::PushToTalk {
            return;
        }
        self.stop_capture();
    }

    /// End Live mode: immediately closes the microphone stream.
    pub fn stop_live(&mut self) {
        if self.activity != MicActivity::Live {
            return;
        }
        self.stop_capture();
    }

    /// Force-close the microphone regardless of mode (Stop / Esc twice / disconnect).
    pub fn stop_all(&mut self) {
        if self.activity != MicActivity::Closed || self.stream.is_running() {
            self.stop_capture();
        }
    }

    /// Notify the watchdog that a PCM chunk arrived for `generation`.
    pub fn note_pcm(&self, generation: u64, now: f64, pill: &PillState) -> WatchAction {
        let mut guard = self.watchdog.lock().unwrap_or_else(|e| e.into_inner());
        guard.on_pcm(generation, now, pill)
    }

    /// Poll the 2 s / 12 s watchdog; if 12 s elapse without PCM, closes the
    /// microphone immediately and returns [`WatchAction::StopCapture`].
    pub fn check_watchdog(&mut self, now: f64, pill: &PillState) -> WatchAction {
        let action = {
            let mut guard = self.watchdog.lock().unwrap_or_else(|e| e.into_inner());
            guard.check(now, pill)
        };
        if matches!(action, WatchAction::StopCapture { .. }) {
            self.stream.stop();
            self.stream.set_callbacks(None, None);
            self.activity = MicActivity::Closed;
        }
        action
    }

    fn start_capture(
        &mut self,
        kind: CaptureKind,
        now: f64,
        on_chunk: ChunkCallback,
        on_level: Option<LevelCallback>,
    ) -> Result<u64, String> {
        let resolved = self.resolve_device_uid();
        self.stream.set_device_uid(resolved);

        let generation = {
            let mut guard = self.watchdog.lock().unwrap_or_else(|e| e.into_inner());
            guard.start(kind, now)
        };
        let watch_ref = Arc::clone(&self.watchdog);
        let guarded_chunk: ChunkCallback = Arc::new(move |chunk| {
            let current = {
                let guard = watch_ref.lock().unwrap_or_else(|e| e.into_inner());
                guard.generation()
            };
            if current == generation {
                on_chunk(chunk);
            }
        });
        let watch_ref_lv = Arc::clone(&self.watchdog);
        let guarded_level = on_level.map(|cb| -> LevelCallback {
            Arc::new(move |lv| {
                let current = {
                    let guard = watch_ref_lv.lock().unwrap_or_else(|e| e.into_inner());
                    guard.generation()
                };
                if current == generation {
                    cb(lv);
                }
            })
        });

        self.stream.set_callbacks(Some(guarded_chunk), guarded_level);
        if let Err(err) = self.stream.start() {
            self.stream.set_callbacks(None, None);
            let mut guard = self.watchdog.lock().unwrap_or_else(|e| e.into_inner());
            guard.stop();
            self.activity = MicActivity::Closed;
            return Err(err);
        }
        self.activity = match kind {
            CaptureKind::PushToTalk => MicActivity::PushToTalk,
            CaptureKind::Live => MicActivity::Live,
        };
        Ok(generation)
    }

    fn stop_capture(&mut self) {
        self.stream.stop();
        self.stream.set_callbacks(None, None);
        let mut guard = self.watchdog.lock().unwrap_or_else(|e| e.into_inner());
        guard.stop();
        self.activity = MicActivity::Closed;
    }
}

impl<S: MicrophoneStream, L: AudioInputListing> Drop for MicController<S, L> {
    fn drop(&mut self) {
        self.stop_all();
    }
}
