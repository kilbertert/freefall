//! PCM conversion to 24 kHz mono 16-bit little-endian, 20–40 ms chunking,
//! RMS dBFS audio metering, and the 2 s / 12 s listening audio watchdog.
//!
//! 1:1 OS-neutral port of macOS `Audio.swift` (`PCMConverter`, `PCMChunker`,
//! `AudioLevel`, `MicrophoneAudioWatch`) and the stall/stop policy from
//! `AppState.swift`.

use std::collections::VecDeque;
use std::f64::consts::PI;

/// Wire sample rate for both `audio_in` (kind 2) and `voice_out` (kind 3).
pub const TARGET_SAMPLE_RATE: u32 = 24_000;
/// Wire channel count (mono).
pub const TARGET_CHANNELS: u16 = 1;
/// Minimum valid chunk duration in milliseconds.
pub const MIN_CHUNK_MS: u32 = 20;
/// Maximum valid chunk duration in milliseconds.
pub const MAX_CHUNK_MS: u32 = 40;
/// Default chunk duration in milliseconds (matches macOS `PCMChunker`).
pub const DEFAULT_CHUNK_MS: u32 = 40;
/// Default chunk size in mono samples (40 ms at 24 kHz = 960 samples).
pub const DEFAULT_CHUNK_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * DEFAULT_CHUNK_MS as usize) / 1000;
/// Default chunk size in bytes (960 samples * 2 bytes/sample = 1920 bytes).
pub const DEFAULT_CHUNK_BYTES: usize = DEFAULT_CHUNK_SAMPLES * 2;

/// Supported input capture sample-rate bounds (8 kHz ..= 192 kHz).
pub const MIN_INPUT_SAMPLE_RATE: u32 = 8_000;
pub const MAX_INPUT_SAMPLE_RATE: u32 = 192_000;

/// Half-width (in output-rate lobes) of the Hann-windowed sinc resampling kernel.
const SINC_LOBES: usize = 4;

/// Sample encoding delivered by the OS capture API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// 32-bit IEEE float in `-1.0..=1.0` (standard WASAPI shared-mode format).
    F32,
    /// Signed 16-bit little-endian integer PCM.
    I16,
    /// Signed 32-bit little-endian integer PCM (also covers 24-in-32 MSB-aligned).
    I32,
}

impl SampleFormat {
    /// Bytes per single-channel sample.
    pub const fn byte_width(self) -> usize {
        match self {
            SampleFormat::F32 | SampleFormat::I32 => 4,
            SampleFormat::I16 => 2,
        }
    }
}

/// How multi-channel microphone buffers map to mono.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLayout {
    /// Standard mono or mapped speaker layout (e.g. stereo L/R). Multi-channel
    /// frames downmix by averaging all channels.
    Standard,
    /// Discrete/unmapped multi-channel microphone array or USB audio interface
    /// (e.g. WASAPI `WAVEFORMATEXTENSIBLE` with `dwChannelMask == 0` or > 2
    /// channels). Explicitly takes **channel 0 only** so silent/unmapped
    /// channels never attenuate or zero out the mono capture.
    Discrete,
}

/// Format description of an input microphone stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
    pub layout: ChannelLayout,
}

impl InputFormat {
    /// Validate and construct an input capture format.
    pub fn new(
        sample_rate: u32,
        channels: u16,
        sample_format: SampleFormat,
        layout: ChannelLayout,
    ) -> Result<Self, String> {
        if !(MIN_INPUT_SAMPLE_RATE..=MAX_INPUT_SAMPLE_RATE).contains(&sample_rate) {
            return Err(format!(
                "unsupported sample rate {sample_rate} Hz (expected {MIN_INPUT_SAMPLE_RATE}..={MAX_INPUT_SAMPLE_RATE})"
            ));
        }
        if channels == 0 {
            return Err("channel count must be at least 1".into());
        }
        Ok(Self {
            sample_rate,
            channels,
            sample_format,
            layout,
        })
    }

    /// Infer an [`InputFormat`] from Windows `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE` fields.
    ///
    /// Discrete multi-channel rule: whenever `channels > 1` and either the
    /// channel mask is zero (no speaker positions, matching Core Audio's
    /// `DiscreteInOrder`) or `channels > 2` (microphone arrays / multi-input
    /// interfaces), select [`ChannelLayout::Discrete`] so channel 0 is captured
    /// verbatim without downmixing against silent channels.
    pub fn from_wasapi(
        sample_rate: u32,
        channels: u16,
        bits_per_sample: u16,
        is_float: bool,
        channel_mask: Option<u32>,
    ) -> Result<Self, String> {
        let sample_format = match (is_float, bits_per_sample) {
            (true, 32) => SampleFormat::F32,
            (false, 16) => SampleFormat::I16,
            (false, 32) => SampleFormat::I32,
            _ => {
                return Err(format!(
                    "unsupported WASAPI format: float={is_float}, bits={bits_per_sample}"
                ));
            }
        };
        let layout = if channels > 1 && (channel_mask == Some(0) || channels > 2) {
            ChannelLayout::Discrete
        } else {
            ChannelLayout::Standard
        };
        Self::new(sample_rate, channels, sample_format, layout)
    }

    /// Bytes per interleaved multi-channel frame.
    pub const fn frame_bytes(self) -> usize {
        self.channels as usize * self.sample_format.byte_width()
    }
}

/// Stateful converter from any supported microphone format (8 kHz..192 kHz,
/// f32/i16/i32, mono/stereo/discrete multi-channel) to 24 kHz mono PCM16.
#[derive(Debug, Clone)]
pub struct PcmConverter {
    input: InputFormat,
    /// Input frames consumed per output frame (`input_rate / 24_000`).
    step: f64,
    /// Half-width in input samples for the windowed-sinc filter.
    radius: usize,
    /// Sinc low-pass cutoff (<= 1.0 when downsampling, 1.0 when upsampling).
    cutoff: f64,
    /// Buffered mono input history (normalized to `-1.0..=1.0`).
    history: VecDeque<f64>,
    /// Current fractional sample position within `history`.
    pos: f64,
    /// Total input frames seen so far (used for initial left padding).
    fed_frames: u64,
}

impl PcmConverter {
    /// Create a converter for `input`.
    pub fn new(input: InputFormat) -> Result<Self, String> {
        let validated = InputFormat::new(input.sample_rate, input.channels, input.sample_format, input.layout)?;
        let step = f64::from(validated.sample_rate) / f64::from(TARGET_SAMPLE_RATE);
        let cutoff = if step > 1.0 { 1.0 / step } else { 1.0 };
        let radius = if validated.sample_rate == TARGET_SAMPLE_RATE {
            0
        } else {
            ((SINC_LOBES as f64) * step.max(1.0)).ceil() as usize
        };
        Ok(Self {
            input: validated,
            step,
            radius,
            cutoff,
            history: VecDeque::new(),
            pos: 0.0,
            fed_frames: 0,
        })
    }

    /// The input format this converter was configured for.
    pub const fn input_format(&self) -> InputFormat {
        self.input
    }

    /// Reset internal resampling state (e.g. between capture runs).
    pub fn reset(&mut self) {
        self.history.clear();
        self.pos = 0.0;
        self.fed_frames = 0;
    }

    /// Convert interleaved raw little-endian bytes (as delivered by WASAPI) into
    /// 24 kHz mono `i16` samples. Trailing incomplete frame bytes are ignored.
    pub fn convert_bytes(&mut self, bytes: &[u8]) -> Vec<i16> {
        let frame_bytes = self.input.frame_bytes();
        let frames = bytes.len() / frame_bytes;
        if frames == 0 {
            return Vec::new();
        }
        let channels = self.input.channels as usize;
        let discrete = self.input.layout == ChannelLayout::Discrete;
        let mut mono = Vec::with_capacity(frames);
        match self.input.sample_format {
            SampleFormat::F32 => {
                for f in 0..frames {
                    let base = f * frame_bytes;
                    let sample = if channels == 1 || discrete {
                        read_f32_le(&bytes[base..base + 4])
                    } else {
                        let mut sum = 0.0;
                        for ch in 0..channels {
                            let off = base + ch * 4;
                            sum += read_f32_le(&bytes[off..off + 4]);
                        }
                        sum / channels as f64
                    };
                    mono.push(sample);
                }
            }
            SampleFormat::I16 => {
                for f in 0..frames {
                    let base = f * frame_bytes;
                    let sample = if channels == 1 || discrete {
                        read_i16_le(&bytes[base..base + 2])
                    } else {
                        let mut sum = 0.0;
                        for ch in 0..channels {
                            let off = base + ch * 2;
                            sum += read_i16_le(&bytes[off..off + 2]);
                        }
                        sum / channels as f64
                    };
                    mono.push(sample);
                }
            }
            SampleFormat::I32 => {
                for f in 0..frames {
                    let base = f * frame_bytes;
                    let sample = if channels == 1 || discrete {
                        read_i32_le(&bytes[base..base + 4])
                    } else {
                        let mut sum = 0.0;
                        for ch in 0..channels {
                            let off = base + ch * 4;
                            sum += read_i32_le(&bytes[off..off + 4]);
                        }
                        sum / channels as f64
                    };
                    mono.push(sample);
                }
            }
        }
        self.push_mono(&mono)
    }

    /// Convert interleaved `f32` samples.
    pub fn convert_f32(&mut self, interleaved: &[f32]) -> Vec<i16> {
        let channels = self.input.channels as usize;
        let frames = interleaved.len() / channels;
        if frames == 0 {
            return Vec::new();
        }
        let discrete = self.input.layout == ChannelLayout::Discrete;
        let mut mono = Vec::with_capacity(frames);
        for f in 0..frames {
            let base = f * channels;
            let sample = if channels == 1 || discrete {
                sanitize_f32(interleaved[base])
            } else {
                let mut sum = 0.0;
                for ch in 0..channels {
                    sum += sanitize_f32(interleaved[base + ch]);
                }
                sum / channels as f64
            };
            mono.push(sample);
        }
        self.push_mono(&mono)
    }

    /// Convert non-interleaved (planar) `f32` channel slices.
    pub fn convert_planar_f32(&mut self, planes: &[&[f32]]) -> Vec<i16> {
        if planes.is_empty() {
            return Vec::new();
        }
        let channels = planes.len().min(self.input.channels as usize);
        let frames = planes[..channels].iter().map(|p| p.len()).min().unwrap_or(0);
        if frames == 0 {
            return Vec::new();
        }
        let discrete = self.input.layout == ChannelLayout::Discrete;
        let mut mono = Vec::with_capacity(frames);
        for f in 0..frames {
            let sample = if channels == 1 || discrete {
                sanitize_f32(planes[0][f])
            } else {
                let mut sum = 0.0;
                for plane in &planes[..channels] {
                    sum += sanitize_f32(plane[f]);
                }
                sum / channels as f64
            };
            mono.push(sample);
        }
        self.push_mono(&mono)
    }

    /// Convert interleaved `i16` samples.
    pub fn convert_i16(&mut self, interleaved: &[i16]) -> Vec<i16> {
        let channels = self.input.channels as usize;
        let frames = interleaved.len() / channels;
        if frames == 0 {
            return Vec::new();
        }
        let discrete = self.input.layout == ChannelLayout::Discrete;
        let mut mono = Vec::with_capacity(frames);
        for f in 0..frames {
            let base = f * channels;
            let sample = if channels == 1 || discrete {
                f64::from(interleaved[base]) / 32768.0
            } else {
                let mut sum = 0.0;
                for ch in 0..channels {
                    sum += f64::from(interleaved[base + ch]) / 32768.0;
                }
                sum / channels as f64
            };
            mono.push(sample);
        }
        self.push_mono(&mono)
    }

    /// Convert interleaved `i32` samples.
    pub fn convert_i32(&mut self, interleaved: &[i32]) -> Vec<i16> {
        let channels = self.input.channels as usize;
        let frames = interleaved.len() / channels;
        if frames == 0 {
            return Vec::new();
        }
        let discrete = self.input.layout == ChannelLayout::Discrete;
        let mut mono = Vec::with_capacity(frames);
        for f in 0..frames {
            let base = f * channels;
            let sample = if channels == 1 || discrete {
                f64::from(interleaved[base]) / 2_147_483_648.0
            } else {
                let mut sum = 0.0;
                for ch in 0..channels {
                    sum += f64::from(interleaved[base + ch]) / 2_147_483_648.0;
                }
                sum / channels as f64
            };
            mono.push(sample);
        }
        self.push_mono(&mono)
    }

    /// Drain any remaining tail samples buffered inside the resampler on stop.
    pub fn flush(&mut self) -> Vec<i16> {
        if self.input.sample_rate == TARGET_SAMPLE_RATE || self.history.is_empty() {
            self.reset();
            return Vec::new();
        }
        let valid_end = self.history.len() as f64;
        // Pad with zeros on the right so the sinc window can finish reading up to valid_end.
        for _ in 0..=self.radius {
            self.history.push_back(0.0);
        }
        let mut out = Vec::new();
        while self.pos < valid_end {
            out.push(quantize_i16(self.sample_sinc(self.pos)));
            self.pos += self.step;
        }
        self.reset();
        out
    }

    fn push_mono(&mut self, mono: &[f64]) -> Vec<i16> {
        if mono.is_empty() {
            return Vec::new();
        }
        if self.input.sample_rate == TARGET_SAMPLE_RATE {
            self.fed_frames += mono.len() as u64;
            return mono.iter().map(|&s| quantize_i16(s)).collect();
        }
        if self.fed_frames == 0 {
            // Left-pad `radius` silent samples so the first output aligns with input t = 0.
            self.history.extend(std::iter::repeat_n(0.0, self.radius));
            self.pos = self.radius as f64;
        }
        self.history.extend(mono.iter().copied());
        self.fed_frames += mono.len() as u64;

        let usable_end = self.history.len().saturating_sub(self.radius) as f64;
        let approx_out = if usable_end > self.pos {
            ((usable_end - self.pos) / self.step).ceil() as usize + 1
        } else {
            0
        };
        let mut out = Vec::with_capacity(approx_out);
        while self.pos + 1e-12 < usable_end {
            out.push(quantize_i16(self.sample_sinc(self.pos)));
            self.pos += self.step;
        }

        // Discard history samples that will never fall inside the sinc window again.
        let floor_pos = self.pos.floor() as usize;
        if floor_pos > self.radius {
            let drop = floor_pos - self.radius;
            self.history.drain(..drop);
            self.pos -= drop as f64;
        }
        out
    }

    fn sample_sinc(&self, pos: f64) -> f64 {
        let center = pos.floor() as isize;
        let r = self.radius as isize;
        let r_f = self.radius as f64;
        let start = (center - r).max(0) as usize;
        let end = ((center + r) as usize).min(self.history.len().saturating_sub(1));

        let mut acc = 0.0;
        let mut weight_sum = 0.0;
        for idx in start..=end {
            let x = pos - idx as f64;
            if x.abs() >= r_f {
                continue;
            }
            // Hann window over [-radius, +radius] times low-pass sinc.
            let win = 0.5 * (1.0 + (PI * x / r_f).cos());
            let sx = x * self.cutoff;
            let sinc = if sx.abs() < 1e-9 {
                1.0
            } else {
                let pix = PI * sx;
                pix.sin() / pix
            };
            let w = win * sinc;
            acc += self.history[idx] * w;
            weight_sum += w;
        }
        if weight_sum.abs() > 1e-12 {
            acc / weight_sum
        } else {
            0.0
        }
    }
}

#[inline]
fn sanitize_f32(v: f32) -> f64 {
    if v.is_finite() {
        f64::from(v).clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn read_f32_le(b: &[u8]) -> f64 {
    sanitize_f32(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
fn read_i16_le(b: &[u8]) -> f64 {
    f64::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0
}

#[inline]
fn read_i32_le(b: &[u8]) -> f64 {
    f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 2_147_483_648.0
}

#[inline]
fn quantize_i16(v: f64) -> i16 {
    if !v.is_finite() {
        return 0;
    }
    let scaled = (v * 32768.0).round();
    scaled.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

/// Collects mono PCM16 samples and emits fixed-size little-endian chunks
/// (20–40 ms; default 40 ms at 24 kHz = 960 samples = 1920 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmChunker {
    samples_per_chunk: usize,
    pending: Vec<i16>,
}

impl Default for PcmChunker {
    fn default() -> Self {
        Self::new(DEFAULT_CHUNK_MS, TARGET_SAMPLE_RATE).expect("default 40 ms @ 24 kHz is valid")
    }
}

impl PcmChunker {
    /// Construct a chunker for `chunk_ms` (must be in `20..=40`) at `sample_rate`.
    pub fn new(chunk_ms: u32, sample_rate: u32) -> Result<Self, String> {
        if !(MIN_CHUNK_MS..=MAX_CHUNK_MS).contains(&chunk_ms) {
            return Err(format!(
                "chunks must be {MIN_CHUNK_MS}..={MAX_CHUNK_MS} ms (got {chunk_ms})"
            ));
        }
        if sample_rate == 0 {
            return Err("sample rate must be positive".into());
        }
        let samples_per_chunk = (sample_rate as usize * chunk_ms as usize) / 1000;
        if samples_per_chunk == 0 {
            return Err("chunk size must be at least 1 sample".into());
        }
        Ok(Self {
            samples_per_chunk,
            pending: Vec::with_capacity(samples_per_chunk * 2),
        })
    }

    /// Samples emitted per complete chunk.
    pub const fn samples_per_chunk(&self) -> usize {
        self.samples_per_chunk
    }

    /// Bytes emitted per complete chunk (`samples_per_chunk * 2`).
    pub const fn bytes_per_chunk(&self) -> usize {
        self.samples_per_chunk * 2
    }

    /// Number of buffered samples not yet emitted.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Push samples and return zero or more full little-endian PCM16 chunks.
    pub fn push(&mut self, samples: &[i16]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= self.samples_per_chunk {
            let chunk: Vec<i16> = self.pending.drain(..self.samples_per_chunk).collect();
            out.push(Self::little_endian(&chunk));
        }
        out
    }

    /// Emit any trailing partial chunk and clear pending samples.
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        if self.pending.is_empty() {
            return None;
        }
        let bytes = Self::little_endian(&self.pending);
        self.pending.clear();
        Some(bytes)
    }

    /// Discard any buffered samples.
    pub fn reset(&mut self) {
        self.pending.clear();
    }

    /// Encode signed 16-bit samples as little-endian bytes.
    pub fn little_endian(samples: &[i16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples.len() * 2);
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    /// Decode little-endian PCM16 bytes into signed 16-bit samples (ignoring a
    /// trailing odd byte if present).
    pub fn from_little_endian(bytes: &[u8]) -> Vec<i16> {
        bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect()
    }
}

/// RMS level in `0.0..=1.0` (`-50..0 dBFS` mapped linearly), driving the
/// companion's listening rings.
pub struct AudioLevel;

impl AudioLevel {
    /// Normalized RMS (`0.0..=1.0`) for signed 16-bit samples.
    pub fn rms(samples: &[i16]) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let mut sum = 0.0;
        for &v in samples {
            let f = f64::from(v) / 32768.0;
            sum += f * f;
        }
        (sum / samples.len() as f64).sqrt()
    }

    /// Loudness in dBFS (`20 * log10(max(rms, 1e-9))`), or `-inf` for exact silence.
    pub fn dbfs(samples: &[i16]) -> f64 {
        let r = Self::rms(samples);
        if r <= 0.0 {
            return f64::NEG_INFINITY;
        }
        20.0 * r.max(1e-9).log10()
    }

    /// Linearly mapped meter level in `0.0..=1.0` across `-50..=0 dBFS`.
    pub fn level(samples: &[i16]) -> f64 {
        let r = Self::rms(samples);
        if r <= 0.0 {
            return 0.0;
        }
        let db = 20.0 * r.max(1e-9).log10();
        ((db + 50.0) / 50.0).clamp(0.0, 1.0)
    }

    /// Convenience meter directly from little-endian PCM16 bytes.
    pub fn level_pcm_le(bytes: &[u8]) -> f64 {
        let samples = PcmChunker::from_little_endian(bytes);
        Self::level(&samples)
    }
}

// ------------------------------------------------------------------ 2 s / 12 s audio watchdog

/// Seconds of missing PCM callbacks before warning `"No microphone audio"`.
pub const WATCH_DEFAULT_TIMEOUT_S: f64 = 2.0;
/// Seconds of missing PCM callbacks before stopping capture (`2.0 + 10.0 = 12.0`).
pub const WATCH_STOP_AFTER_S: f64 = WATCH_DEFAULT_TIMEOUT_S + 10.0;
/// Polling cadence for the listening watchdog.
pub const WATCH_POLL_INTERVAL_S: f64 = 0.25;

/// Warning shown on the companion pill when no PCM arrives for 2 s.
pub const NO_AUDIO_WARNING: &str = "No microphone audio";
/// Error shown when Live stops after 12 s without PCM.
pub const LIVE_MIC_STOPPED: &str = "Microphone stopped: Live is off";
/// Error shown when Push-to-Talk stops after 12 s without PCM.
pub const TALK_MIC_STOPPED: &str = "Microphone stopped: no sound";

/// Watches whether PCM is still arriving while capture is active. Pure and
/// clock-injected so tests can drive stalls and recoveries without waiting.
/// Any PCM counts, including silence: only missing callbacks are a stall.
#[derive(Debug, Clone, PartialEq)]
pub struct MicrophoneAudioWatch {
    timeout: f64,
    started_at: Option<f64>,
    last_pcm: Option<f64>,
    warned: bool,
}

impl Default for MicrophoneAudioWatch {
    fn default() -> Self {
        Self::new(WATCH_DEFAULT_TIMEOUT_S)
    }
}

impl MicrophoneAudioWatch {
    pub const fn new(timeout: f64) -> Self {
        Self {
            timeout,
            started_at: None,
            last_pcm: None,
            warned: false,
        }
    }

    pub const fn timeout(&self) -> f64 {
        self.timeout
    }

    pub const fn is_active(&self) -> bool {
        self.started_at.is_some()
    }

    pub fn start(&mut self, now: f64) {
        self.started_at = Some(now);
        self.last_pcm = None;
        self.warned = false;
    }

    pub fn stop(&mut self) {
        self.started_at = None;
        self.last_pcm = None;
        self.warned = false;
    }

    /// A PCM callback arrived. Returns `true` when this ends a stall that was
    /// already warned about, so the caller can clear the warning once.
    pub fn pcm(&mut self, now: f64) -> bool {
        if self.started_at.is_none() {
            return false;
        }
        self.last_pcm = Some(now);
        let recovered = self.warned;
        self.warned = false;
        recovered
    }

    /// While a warned stall goes on: seconds since the last PCM (or since
    /// capture started). `None` when there is no warned stall.
    pub fn stalled_for(&self, now: f64) -> Option<f64> {
        let start = self.started_at?;
        if !self.warned {
            return None;
        }
        Some(now - self.last_pcm.unwrap_or(start))
    }

    /// True once per stall, when no PCM arrived for `timeout` seconds since
    /// capture started or the last callback.
    pub fn check(&mut self, now: f64) -> bool {
        let Some(start) = self.started_at else {
            return false;
        };
        if self.warned {
            return false;
        }
        if now - self.last_pcm.unwrap_or(start) < self.timeout {
            return false;
        }
        self.warned = true;
        true
    }
}

/// Which capture mode the listening watchdog is guarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    PushToTalk,
    Live,
}

/// Minimal pill/overlay state needed to enforce the non-overwrite rule:
/// a microphone warning or recovery MUST NEVER overwrite a pending confirmation
/// (`.waiting`) or the agent's `.thinking` / `.working` status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PillState {
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
    Done,
    Error(String),
}

impl PillState {
    /// True when the pill may show mic state (warning or recovery to Listening).
    /// Matches macOS `AppState.pillShowsMicState`.
    pub fn allows_mic_state(&self) -> bool {
        match self {
            PillState::Idle | PillState::Listening => true,
            PillState::Error(label) => label == NO_AUDIO_WARNING,
            PillState::Thinking | PillState::Working | PillState::Waiting | PillState::Paused | PillState::Done => {
                false
            }
        }
    }
}

/// Decision produced by [`ListeningWatchdog`] on a tick or PCM arrival.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchAction {
    /// Nothing to change on the companion UI.
    None,
    /// Show (or re-show after the 4 s overlay error reset) `"No microphone audio"`.
    ShowWarning(&'static str),
    /// PCM resumed after a warning: restore `.listening`.
    RecoverListening,
    /// Stalled for `12 s`: stop capture and show the stop message.
    StopCapture { kind: CaptureKind, message: &'static str },
}

/// Full 2 s / 12 s listening watchdog state machine with capture-run generation
/// guarding (late callbacks from an earlier capture run are ignored).
#[derive(Debug, Clone)]
pub struct ListeningWatchdog {
    watch: MicrophoneAudioWatch,
    stop_after: f64,
    generation: u64,
    active_kind: Option<CaptureKind>,
    warning_showing: bool,
}

impl Default for ListeningWatchdog {
    fn default() -> Self {
        Self::new(WATCH_DEFAULT_TIMEOUT_S, WATCH_STOP_AFTER_S)
    }
}

impl ListeningWatchdog {
    pub const fn new(warn_after_s: f64, stop_after_s: f64) -> Self {
        Self {
            watch: MicrophoneAudioWatch::new(warn_after_s),
            stop_after: stop_after_s,
            generation: 0,
            active_kind: None,
            warning_showing: false,
        }
    }

    /// Current capture-run generation token. Pass this to [`Self::on_pcm`].
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub const fn is_active(&self) -> bool {
        self.active_kind.is_some()
    }

    pub const fn warning_showing(&self) -> bool {
        self.warning_showing
    }

    /// Begin watching a new capture run and return its generation token.
    pub fn start(&mut self, kind: CaptureKind, now: f64) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.active_kind = Some(kind);
        self.warning_showing = false;
        self.watch.start(now);
        self.generation
    }

    /// End watching and invalidate all callbacks from the finished run.
    pub fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.active_kind = None;
        self.warning_showing = false;
        self.watch.stop();
    }

    /// Record arrival of a PCM callback tagged with `gen`.
    /// Late callbacks (`gen != current`) are ignored completely.
    pub fn on_pcm(&mut self, generation: u64, now: f64, pill: &PillState) -> WatchAction {
        if generation != self.generation || self.active_kind.is_none() {
            return WatchAction::None;
        }
        let recovered = self.watch.pcm(now);
        if !recovered || !self.warning_showing {
            return WatchAction::None;
        }
        self.warning_showing = false;
        if pill.allows_mic_state() {
            WatchAction::RecoverListening
        } else {
            WatchAction::None
        }
    }

    /// Poll the watchdog (every 0.25 s while active).
    pub fn check(&mut self, now: f64, pill: &PillState) -> WatchAction {
        let Some(kind) = self.active_kind else {
            return WatchAction::None;
        };
        let stalled = self.watch.check(now);
        let stalled_for = self.watch.stalled_for(now);
        if let Some(elapsed) = stalled_for
            && elapsed >= self.stop_after
        {
            self.stop();
            let message = match kind {
                CaptureKind::Live => LIVE_MIC_STOPPED,
                CaptureKind::PushToTalk => TALK_MIC_STOPPED,
            };
            return WatchAction::StopCapture { kind, message };
        }
        if stalled {
            self.warning_showing = true;
        }
        if self.warning_showing && stalled_for.is_some() && pill.allows_mic_state() {
            let already_shown = matches!(pill, PillState::Error(label) if label == NO_AUDIO_WARNING);
            if !already_shown {
                return WatchAction::ShowWarning(NO_AUDIO_WARNING);
            }
        }
        WatchAction::None
    }
}
