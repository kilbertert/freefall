//! 700x520 7-Pane Settings Window (1:1 port of macOS `SettingsView.swift`,
//! `ShortcutRecorder.swift`, `SpeechModel.swift`, and `ChatGPTPlanOption.swift`).
//!
//! Self-contained pure-Rust view-model, layout, interaction actions, and crisp
//! Light/Dark RGBA+PNG renderer with zero extra Cargo dependencies.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Exact macOS Settings window dimensions (DIPs).
pub const SETTINGS_WINDOW_WIDTH: u32 = 700;
pub const SETTINGS_WINDOW_HEIGHT: u32 = 520;
pub const SETTINGS_SIDEBAR_WIDTH: u32 = 170;

/// Current Freefall release version shown in Settings > About.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default local brain WebSocket endpoint.
pub const DEFAULT_BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";

/// Default local Ollama base URL.
pub const DEFAULT_LOCAL_BASE_URL: &str = "http://127.0.0.1:11434/v1";

/// Default Live duplex provider.
pub const DEFAULT_LIVE_PROVIDER: &str = "gemini-live:gemini-live-1";

/// Local loopback Whisper server URL for "Voice stays on this computer".
pub const LOCAL_WHISPER_URL: &str = "http://127.0.0.1:8178/v1";

/// Windows Startup Run registry key shown in General > Startup.
pub const WINDOWS_RUN_REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Windows Credential Manager service prefix.
pub const CREDENTIAL_SERVICE: &str = "ai.freefall.app";

/// Default Windows brain log path shown in General > Brain.
pub const WINDOWS_BRAIN_LOG_PATH: &str = r"%LOCALAPPDATA%\Freefall\logs\brain.log";

/// Maximum Unicode scalar length of a single per-app note (AppNotes parity).
pub const MAX_APP_NOTE_CHARS: usize = 200;

/// Confirmation countdown bounds in seconds (Settings > Safety).
pub const MIN_COUNTDOWN_S: u8 = 1;
pub const MAX_COUNTDOWN_S: u8 = 10;
pub const DEFAULT_COUNTDOWN_S: u8 = 3;

/// GitHub links surfaced in Settings > About.
pub const GITHUB_REPO_URL: &str = "https://github.com/walidboulanouar/freefall";
pub const GITHUB_ISSUES_URL: &str = "https://github.com/walidboulanouar/freefall/issues";
pub const GITHUB_SECURITY_URL: &str = "https://github.com/walidboulanouar/freefall/security";

// ---------------------------------------------------------------------------
// Theme & Design Tokens (Canopy Palette, exact §2.1 / Theme.swift values)
// ---------------------------------------------------------------------------

/// Appearance mode for rendering UI windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [Self; 2] = [Self::Light, Self::Dark];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Straight-alpha sRGBA color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const WHITE: Self = Self::rgb(0xFF, 0xFF, 0xFF);
    pub const BLACK: Self = Self::rgb(0x00, 0x00, 0x00);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn from_hex(hex: u32, alpha: f32) -> Self {
        let a = if alpha <= 0.0 {
            0
        } else if alpha >= 1.0 {
            255
        } else {
            (alpha * 255.0 + 0.5) as u8
        };
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
            a,
        }
    }

    pub const fn with_alpha(self, alpha: f32) -> Self {
        let scaled = (self.a as f32 / 255.0) * alpha;
        let a = if scaled <= 0.0 {
            0
        } else if scaled >= 1.0 {
            255
        } else {
            (scaled * 255.0 + 0.5) as u8
        };
        Self { a, ..self }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| -> u8 { ((a as f32) + ((b as f32) - (a as f32)) * t + 0.5).clamp(0.0, 255.0) as u8 };
        Self {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
            a: mix(self.a, other.a),
        }
    }
}

/// Exact Canopy light/dark color palette from `Theme.swift` (§2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub canopy: Rgba,
    pub canopy_hi: Rgba,
    pub canopy_deep: Rgba,
    pub canopy_soft: Rgba,
    pub sky: Rgba,
    pub hold: Rgba,
    pub hold_deep: Rgba,
    pub cutaway: Rgba,
    pub landed: Rgba,
    pub ink: Rgba,
    pub ink2: Rgba,
    pub ink3: Rgba,
    pub hairline: Rgba,
    pub hairline_strong: Rgba,
    pub surface: Rgba,
    pub surface_sunken: Rgba,
    pub form_backdrop: Rgba,
    pub material_tint: Rgba,
    pub stratos: Rgba,
}

impl Palette {
    pub const fn for_theme(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self {
                canopy: Rgba::from_hex(0xFF6233, 1.0),
                canopy_hi: Rgba::from_hex(0xFF8F61, 1.0),
                canopy_deep: Rgba::from_hex(0xE34A1C, 1.0),
                canopy_soft: Rgba::from_hex(0xFF6233, 0.12),
                sky: Rgba::from_hex(0x5E9BFF, 1.0),
                hold: Rgba::from_hex(0xF2A600, 1.0),
                hold_deep: Rgba::from_hex(0xD48A00, 1.0),
                cutaway: Rgba::from_hex(0xE3365A, 1.0),
                landed: Rgba::from_hex(0x1FA971, 1.0),
                ink: Rgba::from_hex(0x15171C, 1.0),
                ink2: Rgba::from_hex(0x5A606C, 1.0),
                ink3: Rgba::from_hex(0x8C919C, 1.0),
                hairline: Rgba::from_hex(0x15171C, 0.10),
                hairline_strong: Rgba::from_hex(0x15171C, 0.16),
                surface: Rgba::from_hex(0xFFFFFF, 1.0),
                surface_sunken: Rgba::from_hex(0xF2F3F5, 1.0),
                form_backdrop: Rgba::from_hex(0xF7F8FA, 1.0),
                material_tint: Rgba::from_hex(0xFFFFFF, 0.72),
                stratos: Rgba::from_hex(0x0E1222, 1.0),
            },
            ThemeMode::Dark => Self {
                canopy: Rgba::from_hex(0xFF7246, 1.0),
                canopy_hi: Rgba::from_hex(0xFF9C73, 1.0),
                canopy_deep: Rgba::from_hex(0xF0582B, 1.0),
                canopy_soft: Rgba::from_hex(0xFF7246, 0.16),
                sky: Rgba::from_hex(0x7EAFFF, 1.0),
                hold: Rgba::from_hex(0xFFBB2E, 1.0),
                hold_deep: Rgba::from_hex(0xE8A010, 1.0),
                cutaway: Rgba::from_hex(0xFF5577, 1.0),
                landed: Rgba::from_hex(0x38C98B, 1.0),
                ink: Rgba::from_hex(0xF3F4F7, 1.0),
                ink2: Rgba::from_hex(0xA4A9B5, 1.0),
                ink3: Rgba::from_hex(0x6D7380, 1.0),
                hairline: Rgba::from_hex(0xFFFFFF, 0.09),
                hairline_strong: Rgba::from_hex(0xFFFFFF, 0.16),
                surface: Rgba::from_hex(0x1D1F26, 1.0),
                surface_sunken: Rgba::from_hex(0x15171C, 1.0),
                form_backdrop: Rgba::from_hex(0x181A20, 1.0),
                material_tint: Rgba::from_hex(0x1E2028, 0.78),
                stratos: Rgba::from_hex(0x0E1222, 1.0),
            },
        }
    }
}

/// Exact `Theme.TypeScale` sizes (DIPs).
pub mod type_scale {
    pub const DISPLAY: f32 = 26.0;
    pub const TITLE: f32 = 15.0;
    pub const HEADLINE: f32 = 13.0;
    pub const BODY: f32 = 13.0;
    pub const BUBBLE: f32 = 13.5;
    pub const LABEL: f32 = 12.0;
    pub const CALLOUT: f32 = 12.0;
    pub const CAPTION: f32 = 11.0;
    pub const MONO: f32 = 11.0;
    pub const MONO_STRONG: f32 = 11.0;
}

/// Exact `Theme.Radius` values (DIPs).
pub mod radius {
    pub const BUBBLE: f32 = 14.0;
    pub const POPOVER: f32 = 14.0;
    pub const WINDOW: f32 = 12.0;
    pub const CARD: f32 = 10.0;
    pub const FIELD: f32 = 8.0;
    pub const BUTTON: f32 = 7.0;
    pub const SEGMENT: f32 = 7.0;
    pub const KEYCAP: f32 = 8.0;
}

// ---------------------------------------------------------------------------
// Settings Domain & View-Model Types
// ---------------------------------------------------------------------------

/// All 7 Settings panes in exact macOS `SettingsView.Pane` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsPane {
    General,
    Voice,
    Models,
    Safety,
    Shortcuts,
    Privacy,
    About,
}

impl SettingsPane {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Voice,
        Self::Models,
        Self::Safety,
        Self::Shortcuts,
        Self::Privacy,
        Self::About,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Voice => "Voice",
            Self::Models => "Models",
            Self::Safety => "Safety",
            Self::Shortcuts => "Shortcuts",
            Self::Privacy => "Privacy",
            Self::About => "About",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Voice => "voice",
            Self::Models => "models",
            Self::Safety => "safety",
            Self::Shortcuts => "shortcuts",
            Self::Privacy => "privacy",
            Self::About => "about",
        }
    }

    pub fn badge_color(self, p: &Palette) -> Rgba {
        let base = match self {
            Self::General | Self::Shortcuts | Self::About => Rgba::rgb(0x84, 0x8A, 0x96),
            Self::Voice => p.canopy,
            Self::Models => p.sky,
            Self::Safety => p.hold,
            Self::Privacy => p.landed,
        };
        base.with_alpha(0.88)
    }
}

/// Execution mode segmented switch (`Dry-run` | `Background` | `Drive` | `Guide`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputMode {
    DryRun,
    Background,
    Drive,
    Guide,
}

impl InputMode {
    pub const ALL: [Self; 4] = [Self::DryRun, Self::Background, Self::Drive, Self::Guide];

    pub const fn title(self) -> &'static str {
        match self {
            Self::DryRun => "Dry-run",
            Self::Background => "Background",
            Self::Drive => "Drive",
            Self::Guide => "Guide",
        }
    }

    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::DryRun => "dry-run",
            Self::Background => "background",
            Self::Drive => "drive",
            Self::Guide => "guide",
        }
    }

    pub const fn note(self) -> &'static str {
        match self {
            Self::DryRun => "Shows what it would do. Nothing is clicked.",
            Self::Background => "Acts in your apps while you keep working. Your pointer stays put.",
            Self::Drive => "Uses your real mouse and keyboard. Move to take over.",
            Self::Guide => "Explains, points and draws. You do the clicking; it never acts.",
        }
    }

    /// Effective mode after Demo-provider and Drive-consent rules (`BrainLaunch.effectiveMode`).
    pub fn effective(self, provider: &str, drive_consent: bool) -> Self {
        if provider_spec(provider).scripted() {
            return if self == Self::Guide { Self::Guide } else { Self::DryRun };
        }
        if self == Self::Drive && !drive_consent {
            return Self::Background;
        }
        self
    }
}

/// Companion pointer glide speed (`Theme.Buddy.Speed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuddySpeed {
    Slow,
    Normal,
    Fast,
}

impl BuddySpeed {
    pub const ALL: [Self; 3] = [Self::Slow, Self::Normal, Self::Fast];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Slow => "Slow",
            Self::Normal => "Normal",
            Self::Fast => "Fast",
        }
    }

    pub const fn factor(self) -> f64 {
        match self {
            Self::Slow => 0.65,
            Self::Normal => 1.0,
            Self::Fast => 1.6,
        }
    }
}

/// How much pointer motion counts as "you took control" (`PointerTolerance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerTolerance {
    Sensitive,
    Standard,
    Assistive,
}

impl PointerTolerance {
    pub const ALL: [Self; 3] = [Self::Sensitive, Self::Standard, Self::Assistive];
    /// Alias for callers that refer to `Standard` as `Normal`.
    pub const NORMAL: Self = Self::Standard;

    pub const fn title(self) -> &'static str {
        match self {
            Self::Sensitive => "Sensitive",
            Self::Standard => "Normal",
            Self::Assistive => "Assistive",
        }
    }

    pub const fn move_threshold(self) -> usize {
        match self {
            Self::Sensitive => 2,
            Self::Standard | Self::Assistive => 3,
        }
    }

    pub const fn move_window_s(self) -> f64 {
        match self {
            Self::Sensitive | Self::Standard => 0.25,
            Self::Assistive => 0.50,
        }
    }

    pub const fn min_travel_pt(self) -> f64 {
        match self {
            Self::Sensitive | Self::Standard => 0.0,
            Self::Assistive => 48.0,
        }
    }

    pub const fn note(self) -> &'static str {
        match self {
            Self::Sensitive => "The smallest pointer move stops a task.",
            Self::Standard => "A short pointer move stops a task.",
            Self::Assistive => {
                "For gamepad, head and other assistive pointers: drift is ignored, a deliberate move still stops a task."
            }
        }
    }

    pub const fn effective(self, mode: InputMode) -> Self {
        if matches!(mode, InputMode::Background) {
            Self::Standard
        } else {
            self
        }
    }
}

/// Brain WebSocket connection status shown in General & Models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Off,
    Connecting,
    Connected,
    Unreachable(String),
}

impl ConnectionStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Connecting => "Connecting",
            Self::Unreachable(_) => "Not reachable",
            Self::Off => "Not connected",
        }
    }

    pub fn dot_color(&self, p: &Palette) -> Rgba {
        match self {
            Self::Connected => p.landed,
            Self::Connecting => p.hold,
            Self::Unreachable(_) => p.cutaway,
            Self::Off => p.ink3,
        }
    }
}

/// One audio input device (WASAPI endpoint). Listing devices never opens a mic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInputDevice {
    pub id: u32,
    pub uid: String,
    pub name: String,
}

/// Resolves the saved microphone UID against connected devices (`MicrophoneChoice.resolve`).
pub fn resolve_microphone<'a>(uid: Option<&str>, devices: &'a [AudioInputDevice]) -> Option<&'a AudioInputDevice> {
    let uid = uid?;
    devices.iter().find(|d| d.uid == uid)
}

/// Display label for the current microphone choice (`MicrophoneChoice.label`).
pub fn microphone_label(uid: Option<&str>, devices: &[AudioInputDevice]) -> String {
    let Some(uid) = uid else {
        return "System default".into();
    };
    resolve_microphone(Some(uid), devices)
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "Not connected (system default)".into())
}

/// Spoken reply TTS engine (`SpeechSettings.Engine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TtsEngine {
    System,
    OpenAi,
}

impl TtsEngine {
    pub const ALL: [Self; 2] = [Self::System, Self::OpenAi];

    pub const fn title(self) -> &'static str {
        match self {
            Self::System => "System (Windows)",
            Self::OpenAi => "OpenAI (cloud)",
        }
    }
}

/// 3-way TTS mode helper (`System` / `OpenAI` / `Off`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TtsMode {
    Off,
    System,
    OpenAi,
}

impl TtsMode {
    pub const ALL: [Self; 3] = [Self::System, Self::OpenAi, Self::Off];

    pub const fn title(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::OpenAi => "OpenAI",
            Self::Off => "Off",
        }
    }
}

/// All 9 OpenAI cloud TTS voices (`SpeechSettings.cloudVoices`).
pub const CLOUD_VOICES: [&str; 9] = [
    "alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer",
];

/// OpenAI TTS speed mapping from Settings slider rate `0.0..=1.0` (`Speech.swift:138`).
pub fn openai_tts_speed(rate: f64) -> f64 {
    let clamped = rate.clamp(0.0, 1.0);
    let speed = 2.0_f64.powf((clamped - 0.5) * 2.0).clamp(0.25, 4.0);
    (speed * 100.0).round() / 100.0
}

/// Spoken language choices for `stt_language` (`BrainLaunch.Voice.languages`).
pub const STT_LANGUAGES: [(&str, &str); 12] = [
    ("", "Detect automatically"),
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("pt", "Portuguese (Brazil)"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("ru", "Russian"),
];

/// Supported Live duplex mode providers.
pub const LIVE_PROVIDERS: [(&str, &str); 3] = [
    ("gemini-live:gemini-live-1", "Gemini Live (default)"),
    ("gemini-duplex:gemini-live-1", "Gemini Live Full-Duplex"),
    ("openai-realtime:gpt-realtime", "OpenAI Realtime"),
];

/// On-device speech model descriptor (`LocalSpeechModel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSpeechModel {
    pub id: &'static str,
    pub name: &'static str,
    pub size: &'static str,
    pub note: &'static str,
    pub is_default: bool,
}

/// All 4 on-device speech models matching `Protocol.swift` / `local_speech.py`.
pub const LOCAL_SPEECH_MODELS: [LocalSpeechModel; 4] = [
    LocalSpeechModel {
        id: "parakeet:v3",
        name: "Parakeet v3",
        size: "670 MB",
        note: "Recommended. Accurate and quick, 25 European languages.",
        is_default: true,
    },
    LocalSpeechModel {
        id: "canary:180m-flash",
        name: "Canary 180M Flash",
        size: "580 MB",
        note: "Fastest, but misses more words. English, French, German or Spanish.",
        is_default: false,
    },
    LocalSpeechModel {
        id: "whisper:small",
        name: "Whisper Small",
        size: "250 MB",
        note: "Smallest, 99 languages. Quick on CPU; weak on single words.",
        is_default: false,
    },
    LocalSpeechModel {
        id: "whisper:turbo",
        name: "Whisper Turbo",
        size: "1.1 GB",
        note: "Accurate, 99 languages. Uses up to 4 GB of memory.",
        is_default: false,
    },
];

pub fn local_speech_model(id: &str) -> Option<&'static LocalSpeechModel> {
    LOCAL_SPEECH_MODELS.iter().find(|m| m.id == id)
}

/// Per-model download / install state (`SpeechModelState`).
#[derive(Debug, Clone, PartialEq)]
pub enum SpeechModelState {
    Checking,
    Unavailable,
    Missing,
    Downloading(f64),
    Ready,
    Failed(String),
}

impl SpeechModelState {
    pub fn parse_line(line: &str) -> Option<Self> {
        let mut parts = line.trim().splitn(2, ' ');
        let kind = parts.next()?;
        let rest = parts.next().unwrap_or("").trim();
        match kind {
            "unavailable" => Some(Self::Unavailable),
            "missing" => Some(Self::Missing),
            "ready" => Some(Self::Ready),
            "progress" => {
                let p: f64 = rest.parse().ok()?;
                Some(Self::Downloading(p.clamp(0.0, 1.0)))
            }
            "error" => Some(Self::Failed(if rest.is_empty() {
                "The speech model could not be installed.".into()
            } else {
                rest.into()
            })),
            _ => None,
        }
    }
}

/// Pure state machine for on-device speech model installation (`SpeechInstall`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechInstall {
    pub states: BTreeMap<String, SpeechModelState>,
    pub working: Option<String>,
    pub available: bool,
    pub needs_runtime: bool,
    pub removal_errors: BTreeMap<String, String>,
}

impl Default for SpeechInstall {
    fn default() -> Self {
        let mut states = BTreeMap::new();
        for m in LOCAL_SPEECH_MODELS {
            states.insert(m.id.into(), SpeechModelState::Missing);
        }
        Self {
            states,
            working: None,
            available: true,
            needs_runtime: false,
            removal_errors: BTreeMap::new(),
        }
    }
}

impl SpeechInstall {
    pub fn state(&self, id: &str) -> SpeechModelState {
        self.states.get(id).cloned().unwrap_or(SpeechModelState::Checking)
    }

    pub fn installed(&self) -> Vec<&'static str> {
        LOCAL_SPEECH_MODELS
            .iter()
            .filter(|m| self.states.get(m.id) == Some(&SpeechModelState::Ready))
            .map(|m| m.id)
            .collect()
    }

    pub fn apply_status_line(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed == "unavailable" {
            self.available = false;
            return;
        }
        if trimmed == "needs-runtime" {
            self.needs_runtime = true;
            return;
        }
        let mut parts = trimmed.splitn(2, ' ');
        let Some(id) = parts.next() else { return };
        let Some(rest) = parts.next() else { return };
        if local_speech_model(id).is_none() || self.working.as_deref() == Some(id) {
            return;
        }
        if let Some(st) = SpeechModelState::parse_line(rest) {
            self.available = true;
            self.states.insert(id.into(), st);
        }
    }

    pub fn begin_download(&mut self, id: &str) -> bool {
        if self.working.is_some() || self.needs_runtime || local_speech_model(id).is_none() {
            return false;
        }
        if self.states.get(id) == Some(&SpeechModelState::Ready) {
            return false;
        }
        self.removal_errors.remove(id);
        self.working = Some(id.into());
        self.states.insert(id.into(), SpeechModelState::Downloading(0.0));
        true
    }

    pub fn apply_install_line(&mut self, line: &str) {
        let Some(id) = self.working.clone() else { return };
        let Some(next) = SpeechModelState::parse_line(line) else {
            return;
        };
        if let (SpeechModelState::Downloading(p), Some(SpeechModelState::Downloading(prev))) =
            (&next, self.states.get(&id))
            && *p < *prev
        {
            return;
        }
        self.states.insert(id, next);
    }

    pub fn finish_download(&mut self) -> Option<String> {
        let id = self.working.take()?;
        match self.states.get(&id) {
            Some(SpeechModelState::Ready) => Some(id),
            Some(SpeechModelState::Failed(_)) => None,
            _ => {
                self.states
                    .insert(id, SpeechModelState::Failed("The download stopped. Try again.".into()));
                None
            }
        }
    }

    pub fn cancel_download(&mut self) {
        if let Some(id) = self.working.take() {
            self.states.insert(id, SpeechModelState::Missing);
        }
    }

    pub fn mark_removed(&mut self, id: &str) -> bool {
        if self.working.as_deref() == Some(id) {
            return false;
        }
        self.removal_errors.remove(id);
        self.states.insert(id.into(), SpeechModelState::Missing);
        true
    }
}

/// Model provider specification (`BrainLaunch.Provider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSpec {
    pub name: &'static str,
    pub vendor: &'static str,
    pub key_account: Option<&'static str>,
    pub default_model: &'static str,
    pub key_hint: &'static str,
}

impl ProviderSpec {
    pub const fn scripted(&self) -> bool {
        matches!(self.vendor.as_bytes(), b"fake")
    }
}

/// All 8 providers matching `BrainLaunch.providers` (§6.2).
pub const PROVIDERS: [ProviderSpec; 8] = [
    ProviderSpec {
        name: "OpenRouter",
        vendor: "openrouter",
        key_account: Some("OPENROUTER_API_KEY"),
        default_model: "anthropic/claude-haiku-5.5",
        key_hint: "One key for many models: openrouter.ai/keys",
    },
    ProviderSpec {
        name: "OpenAI",
        vendor: "openai",
        key_account: Some("OPENAI_API_KEY"),
        default_model: "gpt-6-luna",
        key_hint: "platform.openai.com/api-keys",
    },
    ProviderSpec {
        name: "Anthropic",
        vendor: "anthropic",
        key_account: Some("ANTHROPIC_API_KEY"),
        default_model: "claude-haiku-5-5",
        key_hint: "console.anthropic.com/settings/keys",
    },
    ProviderSpec {
        name: "Gemini",
        vendor: "gemini",
        key_account: Some("GEMINI_API_KEY"),
        default_model: "gemini-3.1-flash-lite",
        key_hint: "aistudio.google.com/apikey",
    },
    ProviderSpec {
        name: "DeepSeek",
        vendor: "deepseek",
        key_account: Some("DEEPSEEK_API_KEY"),
        default_model: "deepseek-flash",
        key_hint: "platform.deepseek.com/api_keys",
    },
    ProviderSpec {
        name: "Local",
        vendor: "ollama",
        key_account: None,
        default_model: "qwen3-vl:4b-instruct",
        key_hint: "Runs on this computer with Ollama, no key needed",
    },
    ProviderSpec {
        name: "ChatGPT plan",
        vendor: "chatgpt",
        key_account: None,
        default_model: "default",
        key_hint: "Uses your own Codex CLI (codex login), no API key",
    },
    ProviderSpec {
        name: "Demo",
        vendor: "fake",
        key_account: None,
        default_model: "demo",
        key_hint: "A scripted model for a first look: no key, no network",
    },
];

/// All Windows Credential Manager API key accounts (`BrainLaunch.keyAccounts`).
pub const KEY_ACCOUNTS: [&str; 5] = [
    "OPENROUTER_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "DEEPSEEK_API_KEY",
];

pub fn provider_spec(name: &str) -> &'static ProviderSpec {
    PROVIDERS
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .unwrap_or(&PROVIDERS[0])
}

/// Decision model (`--decider`) presets.
pub const DECIDER_PRESETS: [(&str, &str); 4] = [
    ("", "Default (OpenAI Decisions / local fallback)"),
    ("local", "Local heuristic (offline)"),
    ("gemini-decision:gemini-decision-2", "Gemini Decision 2"),
    ("openai-decisions:default", "OpenAI Decisions"),
];

/// Popular 1-click planner model preset chips for a given provider name.
pub fn model_presets_for_provider(provider: &str) -> &'static [&'static str] {
    let trimmed = provider.trim();
    if trimmed.eq_ignore_ascii_case("Gemini") {
        &["gemini-2.5-flash", "gemini-2.5-pro", "gemini-3.1-flash-lite"]
    } else if trimmed.eq_ignore_ascii_case("OpenAI") {
        &["gpt-6-luna", "gpt-5.4-mini", "o4-mini"]
    } else if trimmed.eq_ignore_ascii_case("Anthropic") {
        &["claude-sonnet-4-6", "claude-haiku-4-5", "claude-opus-4-6"]
    } else if trimmed.eq_ignore_ascii_case("Ollama") || trimmed.eq_ignore_ascii_case("Local") {
        &["qwen2.5-vl:7b", "llama3.2-vision"]
    } else {
        &[]
    }
}

/// Codex CLI / ChatGPT plan sign-in status (`ChatGPTPlan.SignIn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatGptSignIn {
    Unchecked,
    Missing,
    Chatgpt,
    ApiKey,
    SignedOut,
    Unknown,
}

impl ChatGptSignIn {
    pub const fn usable(self) -> bool {
        matches!(self, Self::Chatgpt)
    }

    pub const fn can_sign_in(self) -> bool {
        matches!(self, Self::SignedOut | Self::ApiKey | Self::Unknown)
    }

    pub const fn summary(self) -> &'static str {
        match self {
            Self::Unchecked => "Checking for the Codex CLI",
            Self::Missing => "Codex CLI not found. Install it, then run codex login.",
            Self::Chatgpt => "Codex CLI found, signed in with ChatGPT.",
            Self::ApiKey => "Codex is signed in with an API key, not a ChatGPT plan.",
            Self::SignedOut => "Codex CLI found but not signed in. Sign in with ChatGPT to use the plan.",
            Self::Unknown => "Codex CLI found; could not tell if it is signed in.",
        }
    }
}

/// Progress of interactive `codex login` sign-in (`ChatGPTPlan.SignInProgress`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChatGptSignInProgress {
    #[default]
    Idle,
    Waiting {
        page: Option<String>,
    },
    Failed(String),
}

/// KeyCheck live verification verdict (`KeyCheck.Verdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheckVerdict {
    Valid,
    Limited,
    Refused,
    Unreachable,
    NotVerified,
}

impl KeyCheckVerdict {
    pub const fn saves_automatically(self) -> bool {
        matches!(self, Self::Valid | Self::Limited | Self::NotVerified)
    }

    pub const fn from_http_status(status: Option<u16>, custom: bool) -> Self {
        match status {
            None => {
                if custom {
                    Self::NotVerified
                } else {
                    Self::Unreachable
                }
            }
            Some(200..=299) => Self::Valid,
            Some(401 | 403) => Self::Refused,
            Some(402 | 429) => Self::Limited,
            Some(400) if !custom => Self::Refused,
            _ => {
                if custom {
                    Self::NotVerified
                } else {
                    Self::Unreachable
                }
            }
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::Valid => "Key checked and saved in Windows Credential Manager.",
            Self::Limited => "Key accepted and saved, but the company says it is over its limit or out of credit.",
            Self::Refused => "The company refused this key. Check it and paste it again.",
            Self::Unreachable => "Could not check the key (no connection?). Save it anyway, or try again.",
            Self::NotVerified => {
                "Saved in Windows Credential Manager, not verified: your custom base URL could not confirm the key."
            }
        }
    }
}

/// Parses a valid `http`/`https` base URL without credentials, returning `(scheme_lower, host)`.
fn parse_base_url_host(base_url: &str) -> Option<(String, String)> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = trimmed.split_once("://")?;
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "https" && scheme_lower != "http" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || authority.to_ascii_lowercase().contains("%40")
    {
        return None;
    }
    let (raw_host, port_opt) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (h, after) = bracketed.split_once(']')?;
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':')?)
        };
        (h, port)
    } else if let Some((h, p)) = authority.split_once(':') {
        if p.contains(':') {
            return None;
        }
        (h, Some(p))
    } else {
        (authority, None)
    };
    if let Some(p) = port_opt {
        let port_num: u16 = p.parse().ok()?;
        if port_num == 0 {
            return None;
        }
    }
    let host = raw_host.trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    Some((scheme_lower, host.to_string()))
}

/// Exact `KeyCheck.brainAllows` rule: `https://` without userinfo, or `http://`
/// only to loopback (`localhost`, `127.0.0.0/8`, `::1`) unless `allow_cleartext`.
pub fn brain_allows_base_url(base_url: &str, allow_cleartext: bool) -> bool {
    let Some((scheme_lower, host)) = parse_base_url_host(base_url) else {
        return false;
    };
    if scheme_lower == "https" {
        return true;
    }
    allow_cleartext || is_loopback_host(&host)
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if h == "localhost" || h == "::1" || h == "0:0:0:0:0:0:0:1" {
        return true;
    }
    let octets: Vec<&str> = h.split('.').collect();
    octets.len() == 4 && octets[0] == "127" && octets.iter().all(|o| o.parse::<u8>().is_ok())
}

fn is_safe_ms_settings_uri(uri: &str) -> bool {
    let Some(page) = uri.strip_prefix("ms-settings:") else {
        return false;
    };
    !page.is_empty()
        && page
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Credential entry form state (`KeychainDraft`). Never prints raw key text in `Debug` or UI!
#[derive(Clone, Default, PartialEq, Eq)]
pub struct KeychainDraft {
    value: String,
    pub replacing: bool,
    pub save_failed: bool,
    pub checking: bool,
    pub verdict: Option<KeyCheckVerdict>,
}

impl fmt::Debug for KeychainDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeychainDraft")
            .field("has_value", &self.can_save())
            .field("masked_len", &self.masked_len())
            .field("replacing", &self.replacing)
            .field("save_failed", &self.save_failed)
            .field("checking", &self.checking)
            .field("verdict", &self.verdict)
            .finish()
    }
}

impl KeychainDraft {
    pub fn set_value(&mut self, raw: impl Into<String>) {
        self.value = raw.into();
        self.save_failed = false;
        self.verdict = None;
    }

    pub fn push_char(&mut self, ch: char) {
        self.value.push(ch);
        self.save_failed = false;
        self.verdict = None;
    }

    pub fn push_str(&mut self, text: &str) {
        self.value.push_str(text);
        self.save_failed = false;
        self.verdict = None;
    }

    pub fn pop_char(&mut self) -> bool {
        let popped = self.value.pop().is_some();
        if popped {
            self.save_failed = false;
            self.verdict = None;
        }
        popped
    }

    pub fn clear_value(&mut self) -> bool {
        let had = !self.value.is_empty();
        self.value.clear();
        if had {
            self.save_failed = false;
            self.verdict = None;
        }
        had
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    /// Takes the trimmed secret for saving into Windows Credential Manager and
    /// immediately scrubs the in-memory draft buffer.
    pub fn take_trimmed_for_save(&mut self) -> Option<String> {
        let trimmed = self.value.trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        self.value.clear();
        self.replacing = false;
        self.save_failed = false;
        self.checking = true;
        self.verdict = None;
        Some(trimmed)
    }

    pub fn can_save(&self) -> bool {
        !self.value.trim().is_empty()
    }

    /// Number of bullet dots to render (capped so length itself does not reveal exact key size).
    pub fn masked_len(&self) -> usize {
        self.value.trim().chars().count().min(20)
    }

    pub fn masked_display(&self) -> String {
        if self.value.trim().is_empty() {
            String::new()
        } else {
            "•".repeat(self.masked_len().max(8))
        }
    }

    pub fn begin_replacement(&mut self) {
        self.replacing = true;
        self.save_failed = false;
        self.verdict = None;
    }

    /// Persists the trimmed secret via `persist` and clears the in-memory draft on success.
    pub fn save_with(&mut self, persist: impl FnOnce(&str) -> bool) -> bool {
        let key = self.value.trim();
        if key.is_empty() {
            return false;
        }
        if !persist(key) {
            self.save_failed = true;
            return false;
        }
        let verdict = self.verdict;
        *self = Self {
            verdict,
            ..Self::default()
        };
        true
    }
}

// ---------------------------------------------------------------------------
// Shortcuts & ShortcutRecorder State Machine (1:1 port of Shortcuts.swift + ShortcutRecorder.swift)
// ---------------------------------------------------------------------------

/// Global hotkey modifiers (Windows display order: Ctrl, Alt, Shift, Win).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Win,
}

impl Modifier {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
            Self::Win => "Win",
        }
    }
}

/// Platform-neutral key identifier (Win32 VK codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Shortcut {
    pub vk: u16,
    pub modifiers: ModSet,
}

/// Ordered bitset of [`Modifier`] flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ModSet(u8);

impl ModSet {
    pub const EMPTY: Self = Self(0);
    pub const CTRL: Self = Self(1 << 0);
    pub const ALT: Self = Self(1 << 1);
    pub const SHIFT: Self = Self(1 << 2);
    pub const WIN: Self = Self(1 << 3);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn has_strong_modifier(self) -> bool {
        (self.0 & (Self::CTRL.0 | Self::ALT.0 | Self::WIN.0)) != 0
    }

    pub fn list(self) -> Vec<Modifier> {
        let mut out = Vec::new();
        if self.contains(Self::CTRL) {
            out.push(Modifier::Ctrl);
        }
        if self.contains(Self::ALT) {
            out.push(Modifier::Alt);
        }
        if self.contains(Self::SHIFT) {
            out.push(Modifier::Shift);
        }
        if self.contains(Self::WIN) {
            out.push(Modifier::Win);
        }
        out
    }
}

/// Win32 virtual key constants used by Freefall shortcut defaults and rules.
pub mod vk {
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0D;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const DELETE: u16 = 0x2E;
    pub const F1: u16 = 0x70;
    pub const F4: u16 = 0x73;
    pub const F12: u16 = 0x7B;
    pub const F24: u16 = 0x87;
}

impl Shortcut {
    /// Default push-to-talk shortcut: `Ctrl+Space`.
    pub const DEFAULT_TALK: Self = Self {
        vk: vk::SPACE,
        modifiers: ModSet::CTRL,
    };

    /// Fallback push-to-talk shortcut when Windows IME holds `Ctrl+Space`: `Ctrl+Shift+Space`.
    pub const FALLBACK_TALK: Self = Self {
        vk: vk::SPACE,
        modifiers: ModSet::CTRL.union(ModSet::SHIFT),
    };

    /// Default "Open Freefall" shortcut on Windows: `Ctrl+Alt+Space`.
    pub const DEFAULT_OPEN: Self = Self {
        vk: vk::SPACE,
        modifiers: ModSet::CTRL.union(ModSet::ALT),
    };

    pub const fn new(vk: u16, modifiers: ModSet) -> Self {
        Self { vk, modifiers }
    }

    pub const fn is_function_key(self) -> bool {
        self.vk >= vk::F1 && self.vk <= vk::F24
    }

    pub fn key_name(vk_code: u16) -> String {
        match vk_code {
            vk::SPACE => "Space".into(),
            vk::RETURN => "Return".into(),
            vk::TAB => "Tab".into(),
            vk::ESCAPE => "Esc".into(),
            vk::DELETE => "Del".into(),
            0x25 => "Left".into(),
            0x26 => "Up".into(),
            0x27 => "Right".into(),
            0x28 => "Down".into(),
            0x30..=0x39 | 0x41..=0x5A => (vk_code as u8 as char).to_string(),
            vk::F1..=vk::F24 => format!("F{}", vk_code - vk::F1 + 1),
            0xC0 => "`".into(),
            0xBC => ",".into(),
            0xBE => ".".into(),
            0xBF => "/".into(),
            other => format!("Key {other}"),
        }
    }

    pub fn display(self) -> String {
        let mut parts: Vec<String> = self.modifiers.list().into_iter().map(|m| m.label().into()).collect();
        parts.push(Self::key_name(self.vk));
        parts.join("+")
    }
}

/// Conflict returned by [`ShortcutRules::conflict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutConflict {
    pub message: String,
    pub blocking: bool,
}

/// Validation rules for global Windows shortcuts (`ShortcutRules` parity, §6.3).
pub struct ShortcutRules;

impl ShortcutRules {
    /// Checks `s` against Esc, duplicate Freefall slots, missing strong modifiers,
    /// reserved Windows OS shortcuts, and soft `Ctrl+Space` IME warnings.
    pub fn conflict(s: Shortcut, others: &[Shortcut]) -> Option<ShortcutConflict> {
        if s.vk == vk::ESCAPE {
            return Some(ShortcutConflict {
                message: "Esc is kept for stopping: Esc twice always stops everything.".into(),
                blocking: true,
            });
        }
        if others.contains(&s) {
            return Some(ShortcutConflict {
                message: format!(
                    "{} is already a Freefall shortcut. Each one needs its own keys.",
                    s.display()
                ),
                blocking: true,
            });
        }
        if !s.modifiers.has_strong_modifier() && !s.is_function_key() {
            return Some(ShortcutConflict {
                message: "Add Ctrl, Alt or Win so normal typing never triggers it.".into(),
                blocking: true,
            });
        }
        if let Some((name, blocking)) = Self::known_windows_shortcut(s) {
            let message = if blocking {
                format!("{} is used by Windows for {name}.", s.display())
            } else {
                format!(
                    "{} also switches the Windows IME / input source on systems with multiple layouts. Pick another shortcut, for example {}.",
                    s.display(),
                    Shortcut::FALLBACK_TALK.display()
                )
            };
            return Some(ShortcutConflict { message, blocking });
        }
        None
    }

    pub fn allowed(s: Shortcut, others: &[Shortcut]) -> bool {
        !matches!(Self::conflict(s, others), Some(c) if c.blocking)
    }

    fn known_windows_shortcut(s: Shortcut) -> Option<(&'static str, bool)> {
        let m = s.modifiers;
        match (m, s.vk) {
            // Hard-reserved Windows OS / shell / standard editing chords
            (x, vk::TAB) if x == ModSet::ALT || x == ModSet::ALT.union(ModSet::SHIFT) => Some(("switching apps", true)),
            (x, vk::F4) if x == ModSet::ALT => Some(("Close Window", true)),
            (x, vk::DELETE) if x == ModSet::CTRL.union(ModSet::ALT) => Some(("Windows Security", true)),
            (x, b) if x == ModSet::WIN && b == u16::from(b'L') => Some(("Lock Screen", true)),
            (x, vk::SPACE) if x == ModSet::WIN => Some(("switching keyboard layout", true)),
            (x, vk::TAB) if x == ModSet::WIN => Some(("Task View", true)),
            (x, vk::ESCAPE) if x == ModSet::CTRL.union(ModSet::SHIFT) => Some(("Task Manager", true)),
            (x, b) if x == ModSet::WIN && b == u16::from(b'D') => Some(("Show Desktop", true)),
            (x, b) if x == ModSet::WIN && b == u16::from(b'E') => Some(("File Explorer", true)),
            (x, b) if x == ModSet::WIN && b == u16::from(b'R') => Some(("Run dialog", true)),
            (x, b) if x == ModSet::WIN.union(ModSet::SHIFT) && b == u16::from(b'S') => Some(("Snipping Tool", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'C') => Some(("Copy", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'V') => Some(("Paste", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'X') => Some(("Cut", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'Z') => Some(("Undo", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'Y') => Some(("Redo", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'A') => Some(("Select All", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'S') => Some(("Save", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'P') => Some(("Print", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'N') => Some(("New", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'O') => Some(("Open", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'F') => Some(("Find", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'T') => Some(("New Tab", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'W') => Some(("Close Tab", true)),
            (x, b) if x == ModSet::CTRL && b == u16::from(b'Q') => Some(("Quit", true)),
            // Soft non-blocking warning: Windows CJK IME toggle
            (x, vk::SPACE) if x == ModSet::CTRL => Some(("IME input switching", false)),
            _ => None,
        }
    }
}

/// Which editable shortcut slot is targeted in Settings > Shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShortcutSlot {
    Talk,
    Open,
    Stop,
}

impl ShortcutSlot {
    pub const fn clearable(self) -> bool {
        !matches!(self, Self::Talk)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Talk => "Push to talk (hold)",
            Self::Open => "Open Freefall",
            Self::Stop => "Also stop with",
        }
    }
}

/// Interactive `ShortcutRecorder` state machine matching `ShortcutRecorder.swift`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShortcutRecorderState {
    pub recording: Option<ShortcutSlot>,
    pub problems: BTreeMap<&'static str, ShortcutConflict>,
}

impl ShortcutRecorderState {
    fn key(slot: ShortcutSlot) -> &'static str {
        match slot {
            ShortcutSlot::Talk => "talk",
            ShortcutSlot::Open => "open",
            ShortcutSlot::Stop => "stop",
        }
    }

    pub fn is_recording(&self, slot: ShortcutSlot) -> bool {
        self.recording == Some(slot)
    }

    pub fn start(&mut self, slot: ShortcutSlot) {
        self.problems.remove(Self::key(slot));
        self.recording = Some(slot);
    }

    pub fn stop(&mut self) {
        self.recording = None;
    }

    pub fn problem(&self, slot: ShortcutSlot) -> Option<&ShortcutConflict> {
        self.problems.get(Self::key(slot))
    }

    pub fn set_problem(&mut self, slot: ShortcutSlot, conflict: Option<ShortcutConflict>) {
        match conflict {
            Some(c) => {
                self.problems.insert(Self::key(slot), c);
            }
            None => {
                self.problems.remove(Self::key(slot));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Privacy, Memory, Per-App Notes, Permissions & Updates
// ---------------------------------------------------------------------------

/// Screen vs Private one-app capture mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureMode {
    Screen,
    App,
}

impl CaptureMode {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Screen => "Whole screen",
            Self::App => "Private mode: one app",
        }
    }
}

/// Summary of `memory.json` entries shown in Settings > Privacy.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryContents {
    pub preferences: Vec<String>,
    pub tasks: Vec<String>,
}

impl MemoryContents {
    pub fn is_empty(&self) -> bool {
        self.preferences.is_empty() && self.tasks.is_empty()
    }
}

/// Per-app notes table state with confirm-before-remove (`remove_notes_app`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppNotesState {
    pub enabled: bool,
    pub apps: BTreeMap<String, Vec<String>>,
    pub running_apps: Vec<String>,
    pub working: bool,
    pub draft_app: String,
    pub draft_note: String,
    pub editing: Option<(String, usize)>,
    /// The app whose notes Remove is about to delete (asks confirmation first!).
    pub remove_notes_app: Option<String>,
    pub error: Option<String>,
}

impl Default for AppNotesState {
    fn default() -> Self {
        Self {
            enabled: true,
            apps: BTreeMap::new(),
            running_apps: Vec::new(),
            working: false,
            draft_app: String::new(),
            draft_note: String::new(),
            editing: None,
            remove_notes_app: None,
            error: None,
        }
    }
}

impl AppNotesState {
    pub fn can_submit(&self) -> bool {
        !self.working && !self.draft_app.trim().is_empty() && !self.draft_note.trim().is_empty()
    }

    pub fn set_draft_note(&mut self, text: &str) {
        self.draft_note = truncate_scalars(text, MAX_APP_NOTE_CHARS);
        self.error = None;
    }

    pub fn begin_edit(&mut self, app: &str, index: usize) -> bool {
        let Some(existing) = self.apps.get(app).and_then(|v| v.get(index)) else {
            return false;
        };
        self.draft_app = app.to_string();
        self.draft_note = truncate_scalars(existing, MAX_APP_NOTE_CHARS);
        self.editing = Some((app.to_string(), index));
        self.error = None;
        true
    }

    pub fn submit_draft(&mut self) -> bool {
        if !self.can_submit() {
            return false;
        }
        let app = self.draft_app.trim().to_string();
        let note = truncate_scalars(self.draft_note.trim(), MAX_APP_NOTE_CHARS);
        if let Some((orig_app, idx)) = self.editing.take()
            && orig_app == app
            && let Some(list) = self.apps.get_mut(&orig_app)
            && idx < list.len()
        {
            list[idx] = note;
            self.draft_note.clear();
            return true;
        }
        self.apps.entry(app).or_default().push(note);
        self.draft_note.clear();
        true
    }

    /// Requests removal: NEVER deletes immediately — opens confirmation dialog!
    pub fn request_remove(&mut self, app: &str) -> bool {
        if self.working || !self.apps.contains_key(app) {
            return false;
        }
        self.remove_notes_app = Some(app.to_string());
        true
    }

    /// Confirms pending removal dialog (`remove_notes_app`).
    pub fn confirm_remove(&mut self) -> Option<String> {
        let app = self.remove_notes_app.take()?;
        self.apps.remove(&app);
        if self.editing.as_ref().is_some_and(|(a, _)| a == &app) {
            self.editing = None;
            self.draft_note.clear();
        }
        Some(app)
    }

    pub fn cancel_remove(&mut self) {
        self.remove_notes_app = None;
    }
}

/// Windows permission / readiness indicators shown in Settings > Privacy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionStatus {
    pub screen_capture_ok: bool,
    pub accessibility_ok: bool,
    pub microphone_allowed: bool,
    pub microphone_label: String,
}

impl Default for PermissionStatus {
    fn default() -> Self {
        Self {
            screen_capture_ok: true,
            accessibility_ok: true,
            microphone_allowed: true,
            microphone_label: "Allowed".into(),
        }
    }
}

/// Update banner state shown in Settings > About (and General > Startup).
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateBannerStatus {
    Idle,
    Checking,
    UpToDate,
    Available { version: String, summary: String },
    Downloading { version: String, progress: f64 },
    Downloaded { version: String },
    Error(String),
}

// ---------------------------------------------------------------------------
// Complete Settings Window State, Actions & Effects
// ---------------------------------------------------------------------------

/// Editable text fields across Settings panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsTextField {
    BrainUrl,
    SttLanguage,
    Model,
    DeciderModel,
    ApiKey,
    LocalBaseUrl,
    CustomBaseUrl,
    NoteApp,
    NoteBody,
}

/// Interactive draggable sliders in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsSlider {
    Speed,
    VoiceRate,
}

/// Full state of the 700x520 7-Pane Settings Window.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsState {
    pub pane: SettingsPane,
    pub scroll_offset: f32,
    pub focused_field: Option<SettingsTextField>,
    pub field_selected_all: bool,
    pub hover_id: Option<String>,
    pub dragging_slider: Option<SettingsSlider>,

    // General
    pub mode: InputMode,
    pub speed: f64, // 0.0 (Careful) | 0.5 | 1.0 (Fast)
    pub show_buddy: bool,
    pub follow_cursor: bool,
    pub drawing_on: bool,
    pub drawings_visible: bool,
    pub cursor_speed: BuddySpeed,
    pub launch_at_sign_in: bool,
    pub launch_note: Option<String>,
    pub update_daily: bool,
    pub auto_start_brain: bool,
    pub brain_url: String,
    pub brain_status: ConnectionStatus,
    pub brain_note: Option<String>,

    // Voice
    pub microphones: Vec<AudioInputDevice>,
    pub microphone_uid: Option<String>,
    pub mic_level: f32,
    pub mic_testing: bool,
    pub voice_local: bool,
    pub live_provider: String,
    pub stt_language: String,
    pub speech_model: String,
    pub speech_install: SpeechInstall,
    pub voice_on: bool,
    pub voice_engine: TtsEngine,
    pub voice_name: String,
    pub system_voices: Vec<(String, String)>,
    pub voice_rate: f64,

    // Models
    pub provider: String,
    pub model: String,
    pub decider_model: String,
    pub local_base_url: String,
    pub custom_base_url: String,
    pub allow_cleartext_base_url: bool,
    pub saved_key_accounts: BTreeSet<String>,
    pub key_account: String,
    pub key_draft: KeychainDraft,
    pub chatgpt_sign_in: ChatGptSignIn,
    pub chatgpt_signing_in: ChatGptSignInProgress,
    pub provider_before_chatgpt: Option<String>,
    pub model_before_chatgpt: Option<String>,
    pub model_picks_note: String,
    pub ollama_models: Vec<String>,

    // Safety
    pub confirm_risky: bool,
    pub countdown_s: u8,
    pub drive_consent: bool,
    pub pointer_tolerance: PointerTolerance,

    // Shortcuts
    pub talk_shortcut: Shortcut,
    pub open_shortcut: Option<Shortcut>,
    pub stop_shortcut: Option<Shortcut>,
    pub ime_holds_ctrl_space: bool,
    pub shortcut_note: Option<String>,
    pub open_shortcut_note: Option<String>,
    pub recorder: ShortcutRecorderState,

    // Privacy
    pub capture_mode: CaptureMode,
    pub private_app: String,
    pub shareable_apps: Vec<String>,
    pub let_model_see_freefall: bool,
    pub memory_enabled: bool,
    pub memory_contents: MemoryContents,
    pub app_notes: AppNotesState,
    pub permissions: PermissionStatus,
    pub report_note: Option<String>,

    // About & Updates
    pub app_version: String,
    pub task_running: bool,
    pub update_status: UpdateBannerStatus,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            pane: SettingsPane::General,
            scroll_offset: 0.0,
            focused_field: None,
            field_selected_all: false,
            hover_id: None,
            dragging_slider: None,

            mode: InputMode::Background,
            speed: 0.5,
            show_buddy: true,
            follow_cursor: true,
            drawing_on: true,
            drawings_visible: true,
            cursor_speed: BuddySpeed::Normal,
            launch_at_sign_in: false,
            launch_note: None,
            update_daily: false,
            auto_start_brain: true,
            brain_url: DEFAULT_BRAIN_URL.into(),
            brain_status: ConnectionStatus::Connected,
            brain_note: None,

            microphones: vec![AudioInputDevice {
                id: 1,
                uid: "wasapi-default-mic".into(),
                name: "Microphone Array (Realtek Audio)".into(),
            }],
            microphone_uid: None,
            mic_level: 0.0,
            mic_testing: false,
            voice_local: false,
            live_provider: DEFAULT_LIVE_PROVIDER.into(),
            stt_language: String::new(),
            speech_model: String::new(),
            speech_install: SpeechInstall::default(),
            voice_on: false,
            voice_engine: TtsEngine::System,
            voice_name: String::new(),
            system_voices: vec![
                ("ms-zira".into(), "Microsoft Zira (en-US)".into()),
                ("ms-david".into(), "Microsoft David (en-US)".into()),
            ],
            voice_rate: 0.5,

            provider: "OpenAI".into(),
            model: "gpt-6-luna".into(),
            decider_model: String::new(),
            local_base_url: DEFAULT_LOCAL_BASE_URL.into(),
            custom_base_url: String::new(),
            allow_cleartext_base_url: false,
            saved_key_accounts: BTreeSet::new(),
            key_account: "OPENAI_API_KEY".into(),
            key_draft: KeychainDraft::default(),
            chatgpt_sign_in: ChatGptSignIn::Missing,
            chatgpt_signing_in: ChatGptSignInProgress::Idle,
            provider_before_chatgpt: None,
            model_before_chatgpt: None,
            model_picks_note: "Best overall: gpt-6-luna (91% of tasks, all safety checks passed, 3.1 s).".into(),
            ollama_models: vec!["qwen3-vl:4b-instruct".into()],

            confirm_risky: true,
            countdown_s: DEFAULT_COUNTDOWN_S,
            drive_consent: false,
            pointer_tolerance: PointerTolerance::Standard,

            talk_shortcut: Shortcut::DEFAULT_TALK,
            open_shortcut: Some(Shortcut::DEFAULT_OPEN),
            stop_shortcut: None,
            ime_holds_ctrl_space: false,
            shortcut_note: None,
            open_shortcut_note: None,
            recorder: ShortcutRecorderState::default(),

            capture_mode: CaptureMode::Screen,
            private_app: String::new(),
            shareable_apps: vec!["Microsoft Edge".into(), "Notepad".into(), "Visual Studio Code".into()],
            let_model_see_freefall: false,
            memory_enabled: true,
            memory_contents: MemoryContents::default(),
            app_notes: AppNotesState::default(),
            permissions: PermissionStatus::default(),
            report_note: None,

            app_version: APP_VERSION.into(),
            task_running: false,
            update_status: UpdateBannerStatus::Idle,
        }
    }
}

/// Interactive UI actions dispatched by Settings controls.
///
/// Uses a custom [`fmt::Debug`] implementation that redacts [`Self::EditKeyDraft`]
/// so raw API keys can never be leaked through debug formatting or logs.
#[derive(Clone, PartialEq)]
pub enum SettingsAction {
    SelectPane(SettingsPane),
    SetScrollOffset(f32),
    // General
    SetInputMode(InputMode),
    SetSpeed(f64),
    SetShowBuddy(bool),
    SetFollowCursor(bool),
    SetDrawingOn(bool),
    SetDrawingsVisible(bool),
    SetCursorSpeed(BuddySpeed),
    SetLaunchAtSignIn(bool),
    SetUpdateDaily(bool),
    SetAutoStartBrain(bool),
    SetBrainUrl(String),
    RetryBrain,
    RestartBrain,
    OpenBrainLog,
    RunOnboardingAgain,
    // Voice
    SetMicrophone(Option<String>),
    ToggleMicTest,
    SetMicLevel(f32),
    SetVoiceLocal(bool),
    SetLiveProvider(String),
    SetSttLanguage(String),
    SelectSpeechModel(String),
    DownloadSpeechModel(String),
    CancelSpeechDownload,
    RemoveSpeechModel(String),
    SetVoiceOn(bool),
    SetTtsEngine(TtsEngine),
    SetTtsMode(TtsMode),
    SetVoiceName(String),
    SetVoiceRate(f64),
    PlayTestReply,
    // Models
    SetProvider(String),
    SetModel(String),
    SetDeciderModel(String),
    SetCustomBaseUrl(String),
    SetLocalBaseUrl(String),
    RefreshOllamaModels,
    SetUseChatGptPlan(bool),
    CheckChatGptPlan,
    SignInChatGpt,
    CancelChatGptSignIn,
    SelectKeyAccount(String),
    BeginReplaceKey,
    EditKeyDraft(String),
    SaveKeyDraft {
        verdict: Option<KeyCheckVerdict>,
        persisted: bool,
    },
    SubmitKeyDraft,
    RemoveSavedKey(String),
    // Safety
    SetConfirmRisky(bool),
    SetCountdown(u8),
    IncrementCountdown,
    DecrementCountdown,
    SetDriveConsent(bool),
    SetPointerTolerance(PointerTolerance),
    // Shortcuts
    StartRecordingShortcut(ShortcutSlot),
    CancelRecordingShortcut,
    RecordShortcutKey(Shortcut),
    ClearShortcut(ShortcutSlot),
    RestoreDefaultShortcuts,
    // Privacy
    SetCaptureMode(CaptureMode),
    SetPrivateApp(String),
    SetLetModelSeeFreefall(bool),
    SetMemoryEnabled(bool),
    ClearMemory,
    SetNoteDraftApp(String),
    SetNoteDraftText(String),
    EditAppNote {
        app: String,
        index: usize,
    },
    SubmitAppNote,
    RequestRemoveAppNotes(String),
    ConfirmRemoveAppNotes,
    CancelRemoveAppNotes,
    OpenWindowsPermission(&'static str),
    CopyDiagnosticReport {
        clipboard_ok: bool,
    },
    // About
    OpenExternalLink(&'static str),
    CheckForUpdates,
    InstallUpdate,
}

impl fmt::Debug for SettingsAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SelectPane(v) => f.debug_tuple("SelectPane").field(v).finish(),
            Self::SetScrollOffset(v) => f.debug_tuple("SetScrollOffset").field(v).finish(),
            Self::SetInputMode(v) => f.debug_tuple("SetInputMode").field(v).finish(),
            Self::SetSpeed(v) => f.debug_tuple("SetSpeed").field(v).finish(),
            Self::SetShowBuddy(v) => f.debug_tuple("SetShowBuddy").field(v).finish(),
            Self::SetFollowCursor(v) => f.debug_tuple("SetFollowCursor").field(v).finish(),
            Self::SetDrawingOn(v) => f.debug_tuple("SetDrawingOn").field(v).finish(),
            Self::SetDrawingsVisible(v) => f.debug_tuple("SetDrawingsVisible").field(v).finish(),
            Self::SetCursorSpeed(v) => f.debug_tuple("SetCursorSpeed").field(v).finish(),
            Self::SetLaunchAtSignIn(v) => f.debug_tuple("SetLaunchAtSignIn").field(v).finish(),
            Self::SetUpdateDaily(v) => f.debug_tuple("SetUpdateDaily").field(v).finish(),
            Self::SetAutoStartBrain(v) => f.debug_tuple("SetAutoStartBrain").field(v).finish(),
            Self::SetBrainUrl(v) => f.debug_tuple("SetBrainUrl").field(v).finish(),
            Self::RetryBrain => f.write_str("RetryBrain"),
            Self::RestartBrain => f.write_str("RestartBrain"),
            Self::OpenBrainLog => f.write_str("OpenBrainLog"),
            Self::RunOnboardingAgain => f.write_str("RunOnboardingAgain"),
            Self::SetMicrophone(v) => f.debug_tuple("SetMicrophone").field(v).finish(),
            Self::ToggleMicTest => f.write_str("ToggleMicTest"),
            Self::SetMicLevel(v) => f.debug_tuple("SetMicLevel").field(v).finish(),
            Self::SetVoiceLocal(v) => f.debug_tuple("SetVoiceLocal").field(v).finish(),
            Self::SetLiveProvider(v) => f.debug_tuple("SetLiveProvider").field(v).finish(),
            Self::SetSttLanguage(v) => f.debug_tuple("SetSttLanguage").field(v).finish(),
            Self::SelectSpeechModel(v) => f.debug_tuple("SelectSpeechModel").field(v).finish(),
            Self::DownloadSpeechModel(v) => f.debug_tuple("DownloadSpeechModel").field(v).finish(),
            Self::CancelSpeechDownload => f.write_str("CancelSpeechDownload"),
            Self::RemoveSpeechModel(v) => f.debug_tuple("RemoveSpeechModel").field(v).finish(),
            Self::SetVoiceOn(v) => f.debug_tuple("SetVoiceOn").field(v).finish(),
            Self::SetTtsEngine(v) => f.debug_tuple("SetTtsEngine").field(v).finish(),
            Self::SetTtsMode(v) => f.debug_tuple("SetTtsMode").field(v).finish(),
            Self::SetVoiceName(v) => f.debug_tuple("SetVoiceName").field(v).finish(),
            Self::SetVoiceRate(v) => f.debug_tuple("SetVoiceRate").field(v).finish(),
            Self::PlayTestReply => f.write_str("PlayTestReply"),
            Self::SetProvider(v) => f.debug_tuple("SetProvider").field(v).finish(),
            Self::SetModel(v) => f.debug_tuple("SetModel").field(v).finish(),
            Self::SetDeciderModel(v) => f.debug_tuple("SetDeciderModel").field(v).finish(),
            Self::SetCustomBaseUrl(v) => f.debug_tuple("SetCustomBaseUrl").field(v).finish(),
            Self::SetLocalBaseUrl(v) => f.debug_tuple("SetLocalBaseUrl").field(v).finish(),
            Self::RefreshOllamaModels => f.write_str("RefreshOllamaModels"),
            Self::SetUseChatGptPlan(v) => f.debug_tuple("SetUseChatGptPlan").field(v).finish(),
            Self::CheckChatGptPlan => f.write_str("CheckChatGptPlan"),
            Self::SignInChatGpt => f.write_str("SignInChatGpt"),
            Self::CancelChatGptSignIn => f.write_str("CancelChatGptSignIn"),
            Self::SelectKeyAccount(v) => f.debug_tuple("SelectKeyAccount").field(v).finish(),
            Self::BeginReplaceKey => f.write_str("BeginReplaceKey"),
            Self::EditKeyDraft(_) => f.write_str("EditKeyDraft(<redacted>)"),
            Self::SaveKeyDraft { verdict, persisted } => f
                .debug_struct("SaveKeyDraft")
                .field("verdict", verdict)
                .field("persisted", persisted)
                .finish(),
            Self::SubmitKeyDraft => f.write_str("SubmitKeyDraft"),
            Self::RemoveSavedKey(v) => f.debug_tuple("RemoveSavedKey").field(v).finish(),
            Self::SetConfirmRisky(v) => f.debug_tuple("SetConfirmRisky").field(v).finish(),
            Self::SetCountdown(v) => f.debug_tuple("SetCountdown").field(v).finish(),
            Self::IncrementCountdown => f.write_str("IncrementCountdown"),
            Self::DecrementCountdown => f.write_str("DecrementCountdown"),
            Self::SetDriveConsent(v) => f.debug_tuple("SetDriveConsent").field(v).finish(),
            Self::SetPointerTolerance(v) => f.debug_tuple("SetPointerTolerance").field(v).finish(),
            Self::StartRecordingShortcut(v) => f.debug_tuple("StartRecordingShortcut").field(v).finish(),
            Self::CancelRecordingShortcut => f.write_str("CancelRecordingShortcut"),
            Self::RecordShortcutKey(v) => f.debug_tuple("RecordShortcutKey").field(v).finish(),
            Self::ClearShortcut(v) => f.debug_tuple("ClearShortcut").field(v).finish(),
            Self::RestoreDefaultShortcuts => f.write_str("RestoreDefaultShortcuts"),
            Self::SetCaptureMode(v) => f.debug_tuple("SetCaptureMode").field(v).finish(),
            Self::SetPrivateApp(v) => f.debug_tuple("SetPrivateApp").field(v).finish(),
            Self::SetLetModelSeeFreefall(v) => f.debug_tuple("SetLetModelSeeFreefall").field(v).finish(),
            Self::SetMemoryEnabled(v) => f.debug_tuple("SetMemoryEnabled").field(v).finish(),
            Self::ClearMemory => f.write_str("ClearMemory"),
            Self::SetNoteDraftApp(v) => f.debug_tuple("SetNoteDraftApp").field(v).finish(),
            Self::SetNoteDraftText(v) => f.debug_tuple("SetNoteDraftText").field(v).finish(),
            Self::EditAppNote { app, index } => f
                .debug_struct("EditAppNote")
                .field("app", app)
                .field("index", index)
                .finish(),
            Self::SubmitAppNote => f.write_str("SubmitAppNote"),
            Self::RequestRemoveAppNotes(v) => f.debug_tuple("RequestRemoveAppNotes").field(v).finish(),
            Self::ConfirmRemoveAppNotes => f.write_str("ConfirmRemoveAppNotes"),
            Self::CancelRemoveAppNotes => f.write_str("CancelRemoveAppNotes"),
            Self::OpenWindowsPermission(v) => f.debug_tuple("OpenWindowsPermission").field(v).finish(),
            Self::CopyDiagnosticReport { clipboard_ok } => f
                .debug_struct("CopyDiagnosticReport")
                .field("clipboard_ok", clipboard_ok)
                .finish(),
            Self::OpenExternalLink(v) => f.debug_tuple("OpenExternalLink").field(v).finish(),
            Self::CheckForUpdates => f.write_str("CheckForUpdates"),
            Self::InstallUpdate => f.write_str("InstallUpdate"),
        }
    }
}

/// Side effects emitted to the desktop shell / backend when a Settings action runs.
///
/// Uses a custom [`fmt::Debug`] implementation that redacts `secret` in
/// [`Self::SaveCredential`] so API keys can never leak into logs or panic output.
#[derive(Clone, PartialEq, Eq)]
pub enum SettingsEffect {
    BrainSettingsChanged,
    ReconnectBrain,
    RestartBrain,
    OpenBrainLog(String),
    UpdateWindowsRunRegistry {
        enabled: bool,
    },
    RunOnboardingAgain,
    StartMicTest,
    StopMicTest,
    StartSpeechDownload(String),
    CancelSpeechDownload,
    RemoveSpeechModel(String),
    PlayTestReply,
    RefreshOllama,
    CheckChatGptPlan,
    StartChatGptSignIn,
    CancelChatGptSignIn,
    SaveCredential {
        provider: String,
        account: String,
        secret: String,
    },
    KeyCheck {
        provider: String,
        account: String,
        base_url: Option<String>,
    },
    RemoveCredential {
        service: String,
        account: String,
    },
    ShortcutsChanged,
    ClearMemory,
    AppNotesChanged,
    OpenSystemSettings(String),
    CopyDiagnosticReport,
    OpenUrl(String),
    CheckForUpdates,
    InstallUpdate,
}

impl fmt::Debug for SettingsEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BrainSettingsChanged => f.write_str("BrainSettingsChanged"),
            Self::ReconnectBrain => f.write_str("ReconnectBrain"),
            Self::RestartBrain => f.write_str("RestartBrain"),
            Self::OpenBrainLog(v) => f.debug_tuple("OpenBrainLog").field(v).finish(),
            Self::UpdateWindowsRunRegistry { enabled } => f
                .debug_struct("UpdateWindowsRunRegistry")
                .field("enabled", enabled)
                .finish(),
            Self::RunOnboardingAgain => f.write_str("RunOnboardingAgain"),
            Self::StartMicTest => f.write_str("StartMicTest"),
            Self::StopMicTest => f.write_str("StopMicTest"),
            Self::StartSpeechDownload(v) => f.debug_tuple("StartSpeechDownload").field(v).finish(),
            Self::CancelSpeechDownload => f.write_str("CancelSpeechDownload"),
            Self::RemoveSpeechModel(v) => f.debug_tuple("RemoveSpeechModel").field(v).finish(),
            Self::PlayTestReply => f.write_str("PlayTestReply"),
            Self::RefreshOllama => f.write_str("RefreshOllama"),
            Self::CheckChatGptPlan => f.write_str("CheckChatGptPlan"),
            Self::StartChatGptSignIn => f.write_str("StartChatGptSignIn"),
            Self::CancelChatGptSignIn => f.write_str("CancelChatGptSignIn"),
            Self::SaveCredential {
                provider,
                account,
                secret: _,
            } => f
                .debug_struct("SaveCredential")
                .field("provider", provider)
                .field("account", account)
                .field("secret", &"<redacted>")
                .finish(),
            Self::KeyCheck {
                provider,
                account,
                base_url,
            } => f
                .debug_struct("KeyCheck")
                .field("provider", provider)
                .field("account", account)
                .field("base_url", base_url)
                .finish(),
            Self::RemoveCredential { service, account } => f
                .debug_struct("RemoveCredential")
                .field("service", service)
                .field("account", account)
                .finish(),
            Self::ShortcutsChanged => f.write_str("ShortcutsChanged"),
            Self::ClearMemory => f.write_str("ClearMemory"),
            Self::AppNotesChanged => f.write_str("AppNotesChanged"),
            Self::OpenSystemSettings(v) => f.debug_tuple("OpenSystemSettings").field(v).finish(),
            Self::CopyDiagnosticReport => f.write_str("CopyDiagnosticReport"),
            Self::OpenUrl(v) => f.debug_tuple("OpenUrl").field(v).finish(),
            Self::CheckForUpdates => f.write_str("CheckForUpdates"),
            Self::InstallUpdate => f.write_str("InstallUpdate"),
        }
    }
}

impl SettingsState {
    /// Current 3-way TTS mode (`System` / `OpenAI` / `Off`).
    pub fn tts_mode(&self) -> TtsMode {
        if !self.voice_on {
            TtsMode::Off
        } else {
            match self.voice_engine {
                TtsEngine::System => TtsMode::System,
                TtsEngine::OpenAi => TtsMode::OpenAi,
            }
        }
    }

    /// True while Live mode is blocked because voice stays on-device.
    pub fn live_blocked_by_local_voice(&self) -> bool {
        self.voice_local || local_speech_model(&self.speech_model).is_some()
    }

    pub fn use_chatgpt_plan(&self) -> bool {
        self.provider == "ChatGPT plan"
    }

    pub fn has_saved_key(&self, account: &str) -> bool {
        self.saved_key_accounts.contains(account)
    }

    /// Shareable app choices for Private mode, keeping any saved app visible.
    pub fn private_app_choices(&self) -> Vec<String> {
        let mut apps = self.shareable_apps.clone();
        if !self.private_app.is_empty() && !apps.contains(&self.private_app) {
            apps.insert(0, self.private_app.clone());
        }
        apps
    }

    /// Disclosure summary sentence shown in Privacy > What leaves your computer.
    pub fn sending_summary(&self) -> String {
        let p = provider_spec(&self.provider);
        let recipient = match p.vendor {
            "fake" => None,
            "ollama" => {
                let trimmed = self.local_base_url.trim();
                if trimmed.is_empty() {
                    None
                } else if let Some((_, host)) = parse_base_url_host(trimmed) {
                    if is_loopback_host(&host) {
                        None
                    } else {
                        Some(format!("the Ollama server at {host}"))
                    }
                } else {
                    Some("the configured Ollama server".into())
                }
            }
            "chatgpt" => Some("OpenAI".into()),
            _ => Some(p.name.into()),
        };
        let voice_stays = if self.live_blocked_by_local_voice() {
            "; your voice stays on this computer"
        } else {
            ""
        };
        match (self.capture_mode, recipient) {
            (CaptureMode::Screen, None) => "Your screen, voice and app text stay on this computer.".into(),
            (CaptureMode::Screen, Some(who)) => {
                if self.live_blocked_by_local_voice() {
                    format!("Shared with {who} when you ask: your screen and app text{voice_stays}.")
                } else {
                    format!("Shared with {who} when you ask: your screen, voice and app text.")
                }
            }
            (CaptureMode::App, None) => {
                if self.private_app.is_empty() {
                    "Private mode: pick an app to share below.".into()
                } else {
                    format!("Private: only {}, and it stays on this computer.", self.private_app)
                }
            }
            (CaptureMode::App, Some(who)) => {
                if self.private_app.is_empty() {
                    "Private mode: pick an app to share below.".into()
                } else {
                    format!(
                        "Private: {} only, shared with {who} when you ask{voice_stays}.",
                        self.private_app
                    )
                }
            }
        }
    }

    /// Active shortcut for a given slot.
    pub fn shortcut_for(&self, slot: ShortcutSlot) -> Option<Shortcut> {
        match slot {
            ShortcutSlot::Talk => Some(self.talk_shortcut),
            ShortcutSlot::Open => self.open_shortcut,
            ShortcutSlot::Stop => self.stop_shortcut,
        }
    }

    /// Other Freefall shortcuts (used for duplicate detection).
    pub fn other_shortcuts(&self, slot: ShortcutSlot) -> Vec<Shortcut> {
        let mut out = Vec::new();
        for other in [ShortcutSlot::Talk, ShortcutSlot::Open, ShortcutSlot::Stop] {
            if other != slot
                && let Some(s) = self.shortcut_for(other)
            {
                out.push(s);
            }
        }
        out
    }

    /// Live conflict for a shortcut slot (either recorded error or active soft warning).
    pub fn shortcut_conflict(&self, slot: ShortcutSlot) -> Option<ShortcutConflict> {
        if let Some(p) = self.recorder.problem(slot) {
            return Some(p.clone());
        }
        let current = self.shortcut_for(slot)?;
        let others = self.other_shortcuts(slot);
        ShortcutRules::conflict(current, &others)
    }

    /// True if an update is downloaded and can be installed right now (`installGate` refuses during active task).
    pub fn can_install_update(&self) -> bool {
        matches!(self.update_status, UpdateBannerStatus::Downloaded { .. }) && !self.task_running
    }

    /// Applies one user action and returns emitted side effects.
    pub fn apply(&mut self, action: SettingsAction) -> Vec<SettingsEffect> {
        let mut effects = Vec::new();
        match action {
            SettingsAction::SelectPane(p) => {
                if self.pane != p {
                    self.pane = p;
                    self.scroll_offset = 0.0;
                    self.focused_field = None;
                    self.field_selected_all = false;
                    self.dragging_slider = None;
                    self.hover_id = None;
                    self.recorder.stop();
                }
            }
            SettingsAction::SetScrollOffset(y) => {
                self.scroll_offset = y.max(0.0);
            }
            SettingsAction::SetInputMode(m) => {
                if m == InputMode::Drive && !self.drive_consent {
                    // Drive mode is strictly gated by drive_consent.
                    return effects;
                }
                self.mode = m;
            }
            SettingsAction::SetSpeed(v) => {
                let snapped = (v.clamp(0.0, 1.0) * 2.0).round() / 2.0;
                self.speed = snapped;
            }
            SettingsAction::SetShowBuddy(on) => self.show_buddy = on,
            SettingsAction::SetFollowCursor(on) => self.follow_cursor = on,
            SettingsAction::SetDrawingOn(on) => self.drawing_on = on,
            SettingsAction::SetDrawingsVisible(on) => self.drawings_visible = on,
            SettingsAction::SetCursorSpeed(s) => self.cursor_speed = s,
            SettingsAction::SetLaunchAtSignIn(on) => {
                self.launch_at_sign_in = on;
                self.launch_note = Some(if on {
                    format!("Registered in {WINDOWS_RUN_REG_KEY}.")
                } else {
                    "Removed from Windows sign-in startup.".into()
                });
                effects.push(SettingsEffect::UpdateWindowsRunRegistry { enabled: on });
            }
            SettingsAction::SetUpdateDaily(on) => self.update_daily = on,
            SettingsAction::SetAutoStartBrain(on) => self.auto_start_brain = on,
            SettingsAction::SetBrainUrl(url) => {
                self.brain_url = url;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::RetryBrain => {
                self.brain_status = ConnectionStatus::Connecting;
                effects.push(SettingsEffect::ReconnectBrain);
            }
            SettingsAction::RestartBrain => {
                self.brain_status = ConnectionStatus::Connecting;
                effects.push(SettingsEffect::RestartBrain);
            }
            SettingsAction::OpenBrainLog => {
                effects.push(SettingsEffect::OpenBrainLog(WINDOWS_BRAIN_LOG_PATH.into()));
            }
            SettingsAction::RunOnboardingAgain => {
                effects.push(SettingsEffect::RunOnboardingAgain);
            }
            SettingsAction::SetMicrophone(uid) => {
                self.microphone_uid = uid.filter(|u| !u.is_empty());
            }
            SettingsAction::ToggleMicTest => {
                self.mic_testing = !self.mic_testing;
                if self.mic_testing {
                    effects.push(SettingsEffect::StartMicTest);
                } else {
                    self.mic_level = 0.0;
                    effects.push(SettingsEffect::StopMicTest);
                }
            }
            SettingsAction::SetMicLevel(lv) => {
                self.mic_level = lv.clamp(0.0, 1.0);
            }
            SettingsAction::SetVoiceLocal(on) => {
                self.voice_local = on;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetLiveProvider(spec) => {
                self.live_provider = spec;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetSttLanguage(code) => {
                if STT_LANGUAGES.iter().any(|(c, _)| *c == code) {
                    self.stt_language = code;
                    effects.push(SettingsEffect::BrainSettingsChanged);
                }
            }
            SettingsAction::SelectSpeechModel(id) => {
                if id.is_empty()
                    || (local_speech_model(&id).is_some() && self.speech_install.state(&id) == SpeechModelState::Ready)
                {
                    self.speech_model = id;
                    effects.push(SettingsEffect::BrainSettingsChanged);
                }
            }
            SettingsAction::DownloadSpeechModel(id) => {
                if self.speech_install.begin_download(&id) {
                    effects.push(SettingsEffect::StartSpeechDownload(id));
                }
            }
            SettingsAction::CancelSpeechDownload => {
                self.speech_install.cancel_download();
                effects.push(SettingsEffect::CancelSpeechDownload);
            }
            SettingsAction::RemoveSpeechModel(id) => {
                if self.speech_install.mark_removed(&id) {
                    if self.speech_model == id {
                        self.speech_model.clear();
                        effects.push(SettingsEffect::BrainSettingsChanged);
                    }
                    effects.push(SettingsEffect::RemoveSpeechModel(id));
                }
            }
            SettingsAction::SetVoiceOn(on) => self.voice_on = on,
            SettingsAction::SetTtsEngine(eng) => {
                if self.voice_engine != eng {
                    self.voice_engine = eng;
                    self.voice_name.clear();
                }
            }
            SettingsAction::SetTtsMode(mode) => match mode {
                TtsMode::Off => self.voice_on = false,
                TtsMode::System => {
                    self.voice_on = true;
                    if self.voice_engine != TtsEngine::System {
                        self.voice_engine = TtsEngine::System;
                        self.voice_name.clear();
                    }
                }
                TtsMode::OpenAi => {
                    self.voice_on = true;
                    if self.voice_engine != TtsEngine::OpenAi {
                        self.voice_engine = TtsEngine::OpenAi;
                        self.voice_name.clear();
                    }
                }
            },
            SettingsAction::SetVoiceName(v) => self.voice_name = v,
            SettingsAction::SetVoiceRate(r) => self.voice_rate = r.clamp(0.0, 1.0),
            SettingsAction::PlayTestReply => {
                if self.voice_on {
                    effects.push(SettingsEffect::PlayTestReply);
                }
            }
            SettingsAction::SetProvider(name) => {
                let spec = provider_spec(&name);
                self.provider = spec.name.into();
                self.model = spec.default_model.into();
                if let Some(acct) = spec.key_account {
                    self.key_account = acct.into();
                    self.key_draft = KeychainDraft::default();
                }
                if spec.scripted() && self.mode != InputMode::Guide {
                    self.mode = InputMode::DryRun;
                }
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetModel(m) => {
                self.model = m;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetDeciderModel(d) => {
                self.decider_model = d;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetCustomBaseUrl(u) => {
                self.custom_base_url = u;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetLocalBaseUrl(u) => {
                self.local_base_url = u;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::RefreshOllamaModels => {
                effects.push(SettingsEffect::RefreshOllama);
            }
            SettingsAction::SetUseChatGptPlan(on) => {
                if on == self.use_chatgpt_plan() {
                    return effects;
                }
                if on {
                    if !self.chatgpt_sign_in.usable() {
                        return effects;
                    }
                    self.provider_before_chatgpt = Some(self.provider.clone());
                    self.model_before_chatgpt = Some(self.model.clone());
                    let spec = provider_spec("ChatGPT plan");
                    self.provider = spec.name.into();
                    self.model = spec.default_model.into();
                } else {
                    // Never revert back to Demo (exact ChatGPTPlanOption.swift:26 parity).
                    let prev = self
                        .provider_before_chatgpt
                        .as_deref()
                        .filter(|p| !p.eq_ignore_ascii_case("Demo") && !p.eq_ignore_ascii_case("ChatGPT plan"))
                        .unwrap_or("OpenRouter");
                    let spec = provider_spec(prev);
                    let prev_matches = self.provider_before_chatgpt.as_deref() == Some(spec.name);
                    self.provider = spec.name.into();
                    self.model = if prev_matches {
                        self.model_before_chatgpt
                            .clone()
                            .unwrap_or_else(|| spec.default_model.into())
                    } else {
                        spec.default_model.into()
                    };
                }
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::CheckChatGptPlan => {
                effects.push(SettingsEffect::CheckChatGptPlan);
            }
            SettingsAction::SignInChatGpt => {
                if self.chatgpt_sign_in.can_sign_in() {
                    self.chatgpt_signing_in = ChatGptSignInProgress::Waiting { page: None };
                    effects.push(SettingsEffect::StartChatGptSignIn);
                }
            }
            SettingsAction::CancelChatGptSignIn => {
                self.chatgpt_signing_in = ChatGptSignInProgress::Failed("Sign-in cancelled.".into());
                effects.push(SettingsEffect::CancelChatGptSignIn);
            }
            SettingsAction::SelectKeyAccount(acct) => {
                if self.key_account != acct {
                    self.key_account = acct;
                    self.key_draft = KeychainDraft::default();
                }
            }
            SettingsAction::BeginReplaceKey => {
                self.key_draft.begin_replacement();
            }
            SettingsAction::EditKeyDraft(raw) => {
                self.key_draft.set_value(raw);
            }
            SettingsAction::SaveKeyDraft { verdict, persisted } => {
                self.key_draft.verdict = verdict;
                if matches!(verdict, Some(KeyCheckVerdict::Refused)) {
                    // Refused key is never persisted.
                    return effects;
                }
                if self.key_draft.save_with(|_| persisted) {
                    self.saved_key_accounts.insert(self.key_account.clone());
                    // Saving a key while on Demo automatically selects that provider!
                    if self.provider == "Demo"
                        && let Some(p) = PROVIDERS
                            .iter()
                            .find(|p| p.key_account == Some(self.key_account.as_str()))
                    {
                        self.provider = p.name.into();
                        self.model = p.default_model.into();
                    }
                    effects.push(SettingsEffect::BrainSettingsChanged);
                }
            }
            SettingsAction::SubmitKeyDraft => {
                effects.extend(self.submit_key_draft());
            }
            SettingsAction::RemoveSavedKey(acct) => {
                if self.saved_key_accounts.remove(&acct) {
                    if self.key_account == acct {
                        self.key_draft = KeychainDraft::default();
                    }
                    effects.push(SettingsEffect::RemoveCredential {
                        service: CREDENTIAL_SERVICE.into(),
                        account: acct,
                    });
                    effects.push(SettingsEffect::BrainSettingsChanged);
                }
            }
            SettingsAction::SetConfirmRisky(on) => {
                self.confirm_risky = on;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetCountdown(s) => {
                self.countdown_s = s.clamp(MIN_COUNTDOWN_S, MAX_COUNTDOWN_S);
            }
            SettingsAction::IncrementCountdown => {
                self.countdown_s = (self.countdown_s.saturating_add(1)).clamp(MIN_COUNTDOWN_S, MAX_COUNTDOWN_S);
            }
            SettingsAction::DecrementCountdown => {
                self.countdown_s = (self.countdown_s.saturating_sub(1)).clamp(MIN_COUNTDOWN_S, MAX_COUNTDOWN_S);
            }
            SettingsAction::SetDriveConsent(on) => {
                self.drive_consent = on;
                if !on && self.mode == InputMode::Drive {
                    self.mode = InputMode::Background;
                }
            }
            SettingsAction::SetPointerTolerance(t) => {
                self.pointer_tolerance = t;
            }
            SettingsAction::StartRecordingShortcut(slot) => {
                self.recorder.start(slot);
            }
            SettingsAction::CancelRecordingShortcut => {
                self.recorder.stop();
            }
            SettingsAction::RecordShortcutKey(key) => {
                let Some(slot) = self.recorder.recording else {
                    return effects;
                };
                if key.vk == vk::ESCAPE && key.modifiers.is_empty() {
                    self.recorder.stop();
                    return effects;
                }
                let others = self.other_shortcuts(slot);
                let conflict = ShortcutRules::conflict(key, &others);
                let blocking = conflict.as_ref().is_some_and(|c| c.blocking);
                self.recorder.set_problem(slot, conflict);
                if !blocking {
                    match slot {
                        ShortcutSlot::Talk => self.talk_shortcut = key,
                        ShortcutSlot::Open => self.open_shortcut = Some(key),
                        ShortcutSlot::Stop => self.stop_shortcut = Some(key),
                    }
                    effects.push(SettingsEffect::ShortcutsChanged);
                }
                self.recorder.stop();
            }
            SettingsAction::ClearShortcut(slot) => {
                if !slot.clearable() {
                    return effects;
                }
                self.recorder.set_problem(slot, None);
                match slot {
                    ShortcutSlot::Talk => {}
                    ShortcutSlot::Open => self.open_shortcut = None,
                    ShortcutSlot::Stop => self.stop_shortcut = None,
                }
                effects.push(SettingsEffect::ShortcutsChanged);
            }
            SettingsAction::RestoreDefaultShortcuts => {
                self.talk_shortcut = if self.ime_holds_ctrl_space {
                    Shortcut::FALLBACK_TALK
                } else {
                    Shortcut::DEFAULT_TALK
                };
                self.open_shortcut = Some(Shortcut::DEFAULT_OPEN);
                self.stop_shortcut = None;
                self.recorder = ShortcutRecorderState::default();
                effects.push(SettingsEffect::ShortcutsChanged);
            }
            SettingsAction::SetCaptureMode(m) => {
                self.capture_mode = m;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::SetPrivateApp(app) => {
                self.private_app = app;
                if self.capture_mode == CaptureMode::App {
                    effects.push(SettingsEffect::BrainSettingsChanged);
                }
            }
            SettingsAction::SetLetModelSeeFreefall(on) => {
                self.let_model_see_freefall = on;
            }
            SettingsAction::SetMemoryEnabled(on) => {
                self.memory_enabled = on;
                effects.push(SettingsEffect::BrainSettingsChanged);
            }
            SettingsAction::ClearMemory => {
                self.memory_contents = MemoryContents::default();
                effects.push(SettingsEffect::ClearMemory);
            }
            SettingsAction::SetNoteDraftApp(app) => {
                self.app_notes.draft_app = app;
            }
            SettingsAction::SetNoteDraftText(text) => {
                self.app_notes.set_draft_note(&text);
            }
            SettingsAction::EditAppNote { app, index } => {
                self.app_notes.begin_edit(&app, index);
            }
            SettingsAction::SubmitAppNote => {
                if self.app_notes.submit_draft() {
                    effects.push(SettingsEffect::AppNotesChanged);
                }
            }
            SettingsAction::RequestRemoveAppNotes(app) => {
                self.app_notes.request_remove(&app);
            }
            SettingsAction::ConfirmRemoveAppNotes => {
                if self.app_notes.confirm_remove().is_some() {
                    effects.push(SettingsEffect::AppNotesChanged);
                }
            }
            SettingsAction::CancelRemoveAppNotes => {
                self.app_notes.cancel_remove();
            }
            SettingsAction::OpenWindowsPermission(uri) => {
                if is_safe_ms_settings_uri(uri) {
                    effects.push(SettingsEffect::OpenSystemSettings(uri.into()));
                }
            }
            SettingsAction::CopyDiagnosticReport { clipboard_ok } => {
                self.report_note = Some(if clipboard_ok {
                    "Copied".into()
                } else {
                    "Could not copy".into()
                });
                effects.push(SettingsEffect::CopyDiagnosticReport);
            }
            SettingsAction::OpenExternalLink(url) => {
                if url.starts_with("https://") && !url.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    effects.push(SettingsEffect::OpenUrl(url.into()));
                }
            }
            SettingsAction::CheckForUpdates => {
                self.update_status = UpdateBannerStatus::Checking;
                effects.push(SettingsEffect::CheckForUpdates);
            }
            SettingsAction::InstallUpdate => {
                if self.can_install_update() {
                    effects.push(SettingsEffect::InstallUpdate);
                }
            }
        }
        effects
    }

    /// Commits the current `KeychainDraft`, emitting `SaveCredential` (redacted in `Debug`),
    /// `KeyCheck`, and `RestartBrain`.
    pub fn submit_key_draft(&mut self) -> Vec<SettingsEffect> {
        let Some(secret) = self.key_draft.take_trimmed_for_save() else {
            return Vec::new();
        };
        let account = self.key_account.clone();
        let matched_provider = PROVIDERS
            .iter()
            .find(|p| p.key_account == Some(account.as_str()))
            .map(|p| p.name.to_string())
            .unwrap_or_else(|| self.provider.clone());
        self.saved_key_accounts.insert(account.clone());
        if self.provider == "Demo"
            && let Some(p) = PROVIDERS.iter().find(|p| p.key_account == Some(account.as_str()))
        {
            self.provider = p.name.into();
            self.model = p.default_model.into();
        }
        if self.focused_field == Some(SettingsTextField::ApiKey) {
            self.focused_field = None;
            self.field_selected_all = false;
        }
        let base_url = (!self.custom_base_url.trim().is_empty()).then(|| self.custom_base_url.trim().to_string());
        vec![
            SettingsEffect::SaveCredential {
                provider: matched_provider.clone(),
                account: account.clone(),
                secret,
            },
            SettingsEffect::KeyCheck {
                provider: matched_provider,
                account,
                base_url,
            },
            SettingsEffect::RestartBrain,
        ]
    }

    /// Editable text fields currently visible in the active Settings pane.
    pub fn visible_text_fields(&self) -> Vec<SettingsTextField> {
        match self.pane {
            SettingsPane::General => vec![SettingsTextField::BrainUrl],
            SettingsPane::Voice => vec![SettingsTextField::SttLanguage],
            SettingsPane::Models => {
                let mut out = vec![SettingsTextField::Model, SettingsTextField::DeciderModel];
                if !self.has_saved_key(&self.key_account) || self.key_draft.replacing {
                    out.push(SettingsTextField::ApiKey);
                }
                out.push(SettingsTextField::LocalBaseUrl);
                out.push(SettingsTextField::CustomBaseUrl);
                out
            }
            SettingsPane::Privacy => vec![SettingsTextField::NoteApp, SettingsTextField::NoteBody],
            SettingsPane::Safety | SettingsPane::Shortcuts | SettingsPane::About => Vec::new(),
        }
    }

    /// Focuses or blurs a Settings text field. Returns `true` if focus or selection changed.
    pub fn focus_field(&mut self, field: Option<SettingsTextField>) -> bool {
        let resolved = field.filter(|f| self.visible_text_fields().contains(f));
        if self.focused_field != resolved || self.field_selected_all {
            self.focused_field = resolved;
            self.field_selected_all = false;
            true
        } else {
            false
        }
    }

    fn focused_field_is_empty(&self, field: SettingsTextField) -> bool {
        match field {
            SettingsTextField::BrainUrl => self.brain_url.is_empty(),
            SettingsTextField::SttLanguage => self.stt_language.is_empty(),
            SettingsTextField::Model => self.model.is_empty(),
            SettingsTextField::DeciderModel => self.decider_model.is_empty(),
            SettingsTextField::ApiKey => self.key_draft.is_empty(),
            SettingsTextField::LocalBaseUrl => self.local_base_url.is_empty(),
            SettingsTextField::CustomBaseUrl => self.custom_base_url.is_empty(),
            SettingsTextField::NoteApp => self.app_notes.draft_app.is_empty(),
            SettingsTextField::NoteBody => self.app_notes.draft_note.is_empty(),
        }
    }

    fn ensure_focused_visible(&mut self) -> Option<SettingsTextField> {
        let field = self.focused_field?;
        if !self.visible_text_fields().contains(&field) {
            self.focused_field = None;
            self.field_selected_all = false;
            return None;
        }
        Some(field)
    }

    /// Inserts a printable character into the focused Settings text field.
    pub fn on_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        let Some(field) = self.ensure_focused_visible() else {
            return false;
        };
        let replace = self.field_selected_all;
        self.field_selected_all = false;
        match field {
            SettingsTextField::BrainUrl => {
                if replace {
                    self.brain_url.clear();
                }
                self.brain_url.push(ch);
            }
            SettingsTextField::SttLanguage => {
                if replace {
                    self.stt_language.clear();
                }
                self.stt_language.push(ch);
            }
            SettingsTextField::Model => {
                if replace {
                    self.model.clear();
                }
                self.model.push(ch);
            }
            SettingsTextField::DeciderModel => {
                if replace {
                    self.decider_model.clear();
                }
                self.decider_model.push(ch);
            }
            SettingsTextField::ApiKey => {
                if replace {
                    self.key_draft.clear_value();
                }
                self.key_draft.push_char(ch);
            }
            SettingsTextField::LocalBaseUrl => {
                if replace {
                    self.local_base_url.clear();
                }
                self.local_base_url.push(ch);
            }
            SettingsTextField::CustomBaseUrl => {
                if replace {
                    self.custom_base_url.clear();
                }
                self.custom_base_url.push(ch);
            }
            SettingsTextField::NoteApp => {
                if replace {
                    self.app_notes.draft_app.clear();
                }
                self.app_notes.draft_app.push(ch);
            }
            SettingsTextField::NoteBody => {
                let mut next = if replace {
                    String::new()
                } else {
                    self.app_notes.draft_note.clone()
                };
                next.push(ch);
                self.app_notes.set_draft_note(&next);
            }
        }
        true
    }

    /// Deletes the selected text or last character in the focused Settings text field.
    pub fn on_backspace(&mut self) -> bool {
        let Some(field) = self.ensure_focused_visible() else {
            return false;
        };
        let replace = self.field_selected_all;
        self.field_selected_all = false;
        match field {
            SettingsTextField::BrainUrl => clear_or_pop(&mut self.brain_url, replace),
            SettingsTextField::SttLanguage => clear_or_pop(&mut self.stt_language, replace),
            SettingsTextField::Model => clear_or_pop(&mut self.model, replace),
            SettingsTextField::DeciderModel => clear_or_pop(&mut self.decider_model, replace),
            SettingsTextField::ApiKey => {
                if replace {
                    self.key_draft.clear_value()
                } else {
                    self.key_draft.pop_char()
                }
            }
            SettingsTextField::LocalBaseUrl => clear_or_pop(&mut self.local_base_url, replace),
            SettingsTextField::CustomBaseUrl => clear_or_pop(&mut self.custom_base_url, replace),
            SettingsTextField::NoteApp => clear_or_pop(&mut self.app_notes.draft_app, replace),
            SettingsTextField::NoteBody => clear_or_pop(&mut self.app_notes.draft_note, replace),
        }
    }

    /// Clears the focused field when all text is selected (`Del` after `Ctrl+A`).
    pub fn on_delete(&mut self) -> bool {
        if !self.field_selected_all {
            return false;
        }
        self.on_backspace()
    }

    /// Pastes clipboard text (`Ctrl+V`) into the focused Settings text field.
    pub fn on_paste(&mut self, text: &str) -> bool {
        let sanitized: String = text.chars().filter(|c| !c.is_control()).collect();
        if sanitized.is_empty() {
            return false;
        }
        let Some(field) = self.ensure_focused_visible() else {
            return false;
        };
        let replace = self.field_selected_all;
        self.field_selected_all = false;
        match field {
            SettingsTextField::BrainUrl => {
                if replace {
                    self.brain_url.clear();
                }
                self.brain_url.push_str(sanitized.trim());
            }
            SettingsTextField::SttLanguage => {
                if replace {
                    self.stt_language.clear();
                }
                self.stt_language.push_str(sanitized.trim());
            }
            SettingsTextField::Model => {
                if replace {
                    self.model.clear();
                }
                self.model.push_str(sanitized.trim());
            }
            SettingsTextField::DeciderModel => {
                if replace {
                    self.decider_model.clear();
                }
                self.decider_model.push_str(sanitized.trim());
            }
            SettingsTextField::ApiKey => {
                if replace {
                    self.key_draft.clear_value();
                }
                self.key_draft.push_str(sanitized.trim());
            }
            SettingsTextField::LocalBaseUrl => {
                if replace {
                    self.local_base_url.clear();
                }
                self.local_base_url.push_str(sanitized.trim());
            }
            SettingsTextField::CustomBaseUrl => {
                if replace {
                    self.custom_base_url.clear();
                }
                self.custom_base_url.push_str(sanitized.trim());
            }
            SettingsTextField::NoteApp => {
                if replace {
                    self.app_notes.draft_app.clear();
                }
                self.app_notes.draft_app.push_str(&sanitized);
            }
            SettingsTextField::NoteBody => {
                let mut next = if replace {
                    String::new()
                } else {
                    self.app_notes.draft_note.clone()
                };
                next.push_str(&sanitized);
                self.app_notes.set_draft_note(&next);
            }
        }
        true
    }

    /// Selects all text in the focused field (`Ctrl+A`).
    pub fn on_select_all(&mut self) -> bool {
        let Some(field) = self.ensure_focused_visible() else {
            return false;
        };
        if self.focused_field_is_empty(field) {
            return false;
        }
        self.field_selected_all = true;
        true
    }

    /// Commits the focused Settings field on `Return`, emitting any resulting side effects.
    pub fn on_return(&mut self) -> Vec<SettingsEffect> {
        let Some(field) = self.ensure_focused_visible() else {
            return Vec::new();
        };
        self.field_selected_all = false;
        match field {
            SettingsTextField::ApiKey => self.submit_key_draft(),
            SettingsTextField::NoteApp => {
                self.focused_field = Some(SettingsTextField::NoteBody);
                Vec::new()
            }
            SettingsTextField::NoteBody => {
                let eff = self.apply(SettingsAction::SubmitAppNote);
                if !eff.is_empty() {
                    self.focused_field = None;
                }
                eff
            }
            SettingsTextField::BrainUrl => {
                self.brain_url = self.brain_url.trim().to_string();
                self.focused_field = None;
                vec![SettingsEffect::BrainSettingsChanged]
            }
            SettingsTextField::SttLanguage => {
                self.stt_language = self.stt_language.trim().to_string();
                self.focused_field = None;
                vec![SettingsEffect::BrainSettingsChanged]
            }
            SettingsTextField::Model => {
                self.model = self.model.trim().to_string();
                self.focused_field = None;
                vec![SettingsEffect::BrainSettingsChanged]
            }
            SettingsTextField::DeciderModel => {
                self.decider_model = self.decider_model.trim().to_string();
                self.focused_field = None;
                vec![SettingsEffect::BrainSettingsChanged]
            }
            SettingsTextField::LocalBaseUrl => {
                self.local_base_url = self.local_base_url.trim().to_string();
                self.focused_field = None;
                vec![SettingsEffect::BrainSettingsChanged]
            }
            SettingsTextField::CustomBaseUrl => {
                self.custom_base_url = self.custom_base_url.trim().to_string();
                self.focused_field = None;
                vec![SettingsEffect::BrainSettingsChanged]
            }
        }
    }

    /// Cycles focus across visible text fields in the current pane (`Tab` / `Shift+Tab`).
    pub fn on_tab(&mut self, reverse: bool) -> bool {
        let fields = self.visible_text_fields();
        if fields.is_empty() {
            return self.focus_field(None);
        }
        let next = match self.focused_field.and_then(|f| fields.iter().position(|c| *c == f)) {
            None => {
                if reverse {
                    fields.last().copied()
                } else {
                    fields.first().copied()
                }
            }
            Some(idx) => {
                if reverse {
                    if idx == 0 { None } else { Some(fields[idx - 1]) }
                } else if idx + 1 >= fields.len() {
                    None
                } else {
                    Some(fields[idx + 1])
                }
            }
        };
        self.focus_field(next)
    }

    /// Handles a live Win32 key-down event while a `ShortcutRecorder` slot is recording.
    ///
    /// - Bare modifier keys (`Shift`, `Ctrl`, `Alt`, `Win`) are ignored while building a chord.
    /// - Plain `Esc` cancels recording without modifying any saved shortcut.
    /// - Invalid/reserved chords reject with a plain-words error in `self.recorder.problem(slot)`.
    /// - Valid chords update the recorded slot and emit [`SettingsEffect::ShortcutsChanged`].
    pub fn on_record_key(
        &mut self,
        vk_code: u16,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
    ) -> Vec<SettingsEffect> {
        if self.recorder.recording.is_none() {
            return Vec::new();
        }
        if matches!(vk_code, 0x10..=0x12 | 0x5B..=0x5C | 0xA0..=0xA5) {
            return Vec::new();
        }
        let mut mods = ModSet::EMPTY;
        if ctrl {
            mods = mods.union(ModSet::CTRL);
        }
        if alt {
            mods = mods.union(ModSet::ALT);
        }
        if shift {
            mods = mods.union(ModSet::SHIFT);
        }
        if win {
            mods = mods.union(ModSet::WIN);
        }
        self.apply(SettingsAction::RecordShortcutKey(Shortcut::new(vk_code, mods)))
    }

    /// Updates a draggable slider (`Speed` snapped to `0.0` / `0.5` / `1.0`, or `VoiceRate` in `0.0..=1.0`).
    pub fn set_slider_at(&mut self, slider: SettingsSlider, x: f32, rect: Rect) -> bool {
        let ratio = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0) as f64;
        match slider {
            SettingsSlider::Speed => {
                let snapped = (ratio * 2.0).round() / 2.0;
                if (self.speed - snapped).abs() > f64::EPSILON {
                    self.speed = snapped;
                    true
                } else {
                    false
                }
            }
            SettingsSlider::VoiceRate => {
                let rounded = (ratio * 100.0).round() / 100.0;
                if (self.voice_rate - rounded).abs() > f64::EPSILON {
                    self.voice_rate = rounded;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Handles left-click hit testing for text fields, sliders, shortcut recorder buttons,
    /// API key Save/Replace, and Per-App Notes controls.
    pub fn on_mouse_down(&mut self, x: f32, y: f32, layout: &SettingsLayout) -> Vec<SettingsEffect> {
        let Some(hit) = layout.hit_region_at(x, y) else {
            self.focus_field(None);
            self.dragging_slider = None;
            return Vec::new();
        };
        let id = hit.id.clone();
        let rect = hit.rect;
        match id.as_str() {
            "general:brain_url" => {
                self.focus_field(Some(SettingsTextField::BrainUrl));
                Vec::new()
            }
            "general:speed" => {
                self.focus_field(None);
                self.dragging_slider = Some(SettingsSlider::Speed);
                self.set_slider_at(SettingsSlider::Speed, x, rect);
                Vec::new()
            }
            "voice:stt_language" => {
                self.focus_field(Some(SettingsTextField::SttLanguage));
                Vec::new()
            }
            "voice:voice_rate" => {
                self.focus_field(None);
                self.dragging_slider = Some(SettingsSlider::VoiceRate);
                self.set_slider_at(SettingsSlider::VoiceRate, x, rect);
                Vec::new()
            }
            "models:model" => {
                self.focus_field(Some(SettingsTextField::Model));
                Vec::new()
            }
            "models:provider" => {
                self.focus_field(None);
                let choices: Vec<&str> = PROVIDERS
                    .iter()
                    .filter(|p| p.name != "ChatGPT plan")
                    .map(|p| p.name)
                    .collect();
                let idx = choices
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(&self.provider))
                    .map(|i| (i + 1) % choices.len())
                    .unwrap_or(0);
                let next = choices[idx].to_string();
                self.apply(SettingsAction::SetProvider(next))
            }
            "models:key_account" => {
                self.focus_field(None);
                let idx = KEY_ACCOUNTS
                    .iter()
                    .position(|a| *a == self.key_account)
                    .map(|i| (i + 1) % KEY_ACCOUNTS.len())
                    .unwrap_or(0);
                self.apply(SettingsAction::SelectKeyAccount(KEY_ACCOUNTS[idx].to_string()))
            }
            "voice:microphone" => {
                self.focus_field(None);
                let mut choices: Vec<Option<String>> = vec![None];
                for m in &self.microphones {
                    choices.push(Some(m.uid.clone()));
                }
                let idx = choices
                    .iter()
                    .position(|u| u == &self.microphone_uid)
                    .map(|i| (i + 1) % choices.len())
                    .unwrap_or(0);
                self.apply(SettingsAction::SetMicrophone(choices[idx].clone()))
            }
            "voice:live_provider" => {
                self.focus_field(None);
                if self.live_blocked_by_local_voice() {
                    return Vec::new();
                }
                let idx = LIVE_PROVIDERS
                    .iter()
                    .position(|(k, _)| *k == self.live_provider)
                    .map(|i| (i + 1) % LIVE_PROVIDERS.len())
                    .unwrap_or(0);
                self.apply(SettingsAction::SetLiveProvider(LIVE_PROVIDERS[idx].0.to_string()))
            }
            "voice:voice_name" => {
                self.focus_field(None);
                let mut choices: Vec<String> = vec![String::new()];
                match self.voice_engine {
                    TtsEngine::System => {
                        for (id, _) in &self.system_voices {
                            choices.push(id.clone());
                        }
                    }
                    TtsEngine::OpenAi => {
                        for name in ["alloy", "ash", "coral", "nova", "sage", "verse"] {
                            choices.push(name.to_string());
                        }
                    }
                }
                let idx = choices
                    .iter()
                    .position(|v| *v == self.voice_name)
                    .map(|i| (i + 1) % choices.len())
                    .unwrap_or(0);
                self.apply(SettingsAction::SetVoiceName(choices[idx].clone()))
            }
            "privacy:private_app" => {
                self.focus_field(None);
                let choices = self.private_app_choices();
                if choices.is_empty() {
                    return Vec::new();
                }
                let idx = choices
                    .iter()
                    .position(|a| *a == self.private_app)
                    .map(|i| (i + 1) % choices.len())
                    .unwrap_or(0);
                self.apply(SettingsAction::SetPrivateApp(choices[idx].clone()))
            }
            "models:decider" => {
                self.focus_field(None);
                let next = if self.decider_model.eq_ignore_ascii_case("local") {
                    String::new()
                } else {
                    "local".to_string()
                };
                self.apply(SettingsAction::SetDeciderModel(next))
            }
            "models:decider_model" => {
                self.focus_field(Some(SettingsTextField::DeciderModel));
                Vec::new()
            }
            "models:api_key" => {
                self.focus_field(Some(SettingsTextField::ApiKey));
                Vec::new()
            }
            "models:local_base_url" => {
                self.focus_field(Some(SettingsTextField::LocalBaseUrl));
                Vec::new()
            }
            "models:custom_base_url" => {
                self.focus_field(Some(SettingsTextField::CustomBaseUrl));
                Vec::new()
            }
            "models:save_key" => self.submit_key_draft(),
            "models:replace_key" => {
                let eff = self.apply(SettingsAction::BeginReplaceKey);
                self.focus_field(Some(SettingsTextField::ApiKey));
                eff
            }
            "models:remove_key" => {
                let acct = self.key_account.clone();
                self.apply(SettingsAction::RemoveSavedKey(acct))
            }
            "privacy:note_app" => {
                self.focus_field(Some(SettingsTextField::NoteApp));
                Vec::new()
            }
            "privacy:note_body" => {
                self.focus_field(Some(SettingsTextField::NoteBody));
                Vec::new()
            }
            "privacy:add_note" => {
                let eff = self.apply(SettingsAction::SubmitAppNote);
                if !eff.is_empty() {
                    self.focus_field(None);
                }
                eff
            }
            "privacy:confirm_remove_notes" => self.apply(SettingsAction::ConfirmRemoveAppNotes),
            "privacy:cancel_remove_notes" => self.apply(SettingsAction::CancelRemoveAppNotes),
            "voice:cancel_download" => {
                self.focus_field(None);
                self.apply(SettingsAction::CancelSpeechDownload)
            }
            "shortcuts:reset_defaults" => self.apply(SettingsAction::RestoreDefaultShortcuts),
            other => {
                self.focus_field(None);
                if let Some(preset) = other.strip_prefix("models:preset:") {
                    return self.apply(SettingsAction::SetModel(preset.to_string()));
                }
                if let Some(model_id) = other.strip_prefix("voice:select_model:") {
                    return self.apply(SettingsAction::SelectSpeechModel(model_id.to_string()));
                }
                if let Some(model_id) = other.strip_prefix("voice:download_model:") {
                    return self.apply(SettingsAction::DownloadSpeechModel(model_id.to_string()));
                }
                if let Some(model_id) = other.strip_prefix("voice:remove_model:") {
                    return self.apply(SettingsAction::RemoveSpeechModel(model_id.to_string()));
                }
                if let Some(slug) = other.strip_prefix("pane:")
                    && let Some(pane) = SettingsPane::ALL.into_iter().find(|p| p.slug() == slug)
                {
                    return self.apply(SettingsAction::SelectPane(pane));
                }
                if let Some(slot_name) = other.strip_prefix("shortcuts:record:")
                    && let Some(slot) = parse_shortcut_slot(slot_name)
                {
                    return if self.recorder.is_recording(slot) {
                        self.apply(SettingsAction::CancelRecordingShortcut)
                    } else {
                        self.apply(SettingsAction::StartRecordingShortcut(slot))
                    };
                }
                if let Some(slot_name) = other.strip_prefix("shortcuts:clear:")
                    && let Some(slot) = parse_shortcut_slot(slot_name)
                {
                    return self.apply(SettingsAction::ClearShortcut(slot));
                }
                if let Some(app) = other.strip_prefix("privacy:edit_note:") {
                    let eff = self.apply(SettingsAction::EditAppNote {
                        app: app.to_string(),
                        index: 0,
                    });
                    self.focus_field(Some(SettingsTextField::NoteBody));
                    return eff;
                }
                if let Some(app) = other.strip_prefix("privacy:remove_notes:") {
                    return self.apply(SettingsAction::RequestRemoveAppNotes(app.to_string()));
                }
                Vec::new()
            }
        }
    }

    /// Ends any active slider drag on left-button release.
    pub fn on_mouse_up(&mut self) {
        self.dragging_slider = None;
    }

    /// Updates hover state (and drags any active slider). Returns `true` ONLY when hovered
    /// control ID changes or a dragged slider's value changes (suppressing redundant repaints).
    pub fn on_mouse_move(&mut self, x: f32, y: f32, layout: &SettingsLayout) -> bool {
        let mut changed = false;
        if let Some(slider) = self.dragging_slider {
            let id = match slider {
                SettingsSlider::Speed => "general:speed",
                SettingsSlider::VoiceRate => "voice:voice_rate",
            };
            if let Some(rect) = layout.rect_of(id) {
                changed |= self.set_slider_at(slider, x, rect);
            }
        }
        let next = layout.hit_test(x, y).map(str::to_string);
        if next != self.hover_id {
            self.hover_id = next;
            changed = true;
        }
        changed
    }
}

fn clear_or_pop(buf: &mut String, clear_all: bool) -> bool {
    if clear_all {
        let had = !buf.is_empty();
        buf.clear();
        had
    } else {
        buf.pop().is_some()
    }
}

fn parse_shortcut_slot(name: &str) -> Option<ShortcutSlot> {
    match name {
        "Talk" => Some(ShortcutSlot::Talk),
        "Open" => Some(ShortcutSlot::Open),
        "Stop" => Some(ShortcutSlot::Stop),
        _ => None,
    }
}

fn truncate_scalars(text: &str, max_scalars: usize) -> String {
    text.chars().take(max_scalars).collect()
}

/// Interactive hit region recorded during Settings layout.
#[derive(Debug, Clone, PartialEq)]
pub struct HitRegion {
    pub id: String,
    pub rect: Rect,
}

/// Computed layout output (hit regions + total scrollable height).
#[derive(Debug, Clone, Default)]
pub struct SettingsLayout {
    pub content_height: f32,
    pub hit_regions: Vec<HitRegion>,
}

impl SettingsLayout {
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&str> {
        self.hit_regions
            .iter()
            .rev()
            .find(|r| r.rect.contains(x, y))
            .map(|r| r.id.as_str())
    }

    pub fn hit_region_at(&self, x: f32, y: f32) -> Option<&HitRegion> {
        self.hit_regions.iter().rev().find(|r| r.rect.contains(x, y))
    }

    pub fn rect_of(&self, id: &str) -> Option<Rect> {
        self.hit_regions.iter().rev().find(|r| r.id == id).map(|r| r.rect)
    }
}

// ---------------------------------------------------------------------------
// Sample State & High-Level Renderers
// ---------------------------------------------------------------------------

/// Realistic sample Settings state (zero secrets!) for screenshots & previews.
pub fn sample_settings_state(pane: SettingsPane) -> SettingsState {
    let mut s = SettingsState {
        pane,
        mode: InputMode::Background,
        speed: 0.5,
        show_buddy: true,
        follow_cursor: true,
        drawing_on: true,
        drawings_visible: true,
        cursor_speed: BuddySpeed::Normal,
        launch_at_sign_in: true,
        update_daily: false,
        auto_start_brain: true,
        brain_status: ConnectionStatus::Connected,
        microphones: vec![
            AudioInputDevice {
                id: 1,
                uid: "wasapi-realtek".into(),
                name: "Microphone Array (Realtek Audio)".into(),
            },
            AudioInputDevice {
                id: 2,
                uid: "wasapi-usb".into(),
                name: "Blue Yeti USB Microphone".into(),
            },
        ],
        microphone_uid: Some("wasapi-realtek".into()),
        mic_level: 0.58,
        mic_testing: true,
        voice_local: false,
        live_provider: DEFAULT_LIVE_PROVIDER.into(),
        stt_language: "en".into(),
        speech_model: "parakeet:v3".into(),
        voice_on: true,
        voice_engine: TtsEngine::System,
        voice_name: "ms-zira".into(),
        voice_rate: 0.5,
        provider: "OpenAI".into(),
        model: "gpt-6-luna".into(),
        decider_model: String::new(),
        key_account: "OPENAI_API_KEY".into(),
        chatgpt_sign_in: ChatGptSignIn::Chatgpt,
        confirm_risky: true,
        countdown_s: 3,
        drive_consent: false,
        pointer_tolerance: PointerTolerance::Standard,
        talk_shortcut: Shortcut::DEFAULT_TALK,
        open_shortcut: Some(Shortcut::DEFAULT_OPEN),
        stop_shortcut: None,
        ime_holds_ctrl_space: true,
        capture_mode: CaptureMode::Screen,
        private_app: "Microsoft Edge".into(),
        let_model_see_freefall: false,
        memory_enabled: true,
        memory_contents: MemoryContents {
            preferences: vec!["Sign team emails with Best, Alex".into()],
            tasks: vec!["Search for Jev in Directory".into()],
        },
        update_status: UpdateBannerStatus::UpToDate,
        ..SettingsState::default()
    };
    s.saved_key_accounts.insert("OPENAI_API_KEY".into());
    s.saved_key_accounts.insert("OPENROUTER_API_KEY".into());
    s.speech_install
        .states
        .insert("parakeet:v3".into(), SpeechModelState::Ready);
    s.speech_install
        .states
        .insert("canary:180m-flash".into(), SpeechModelState::Missing);
    s.speech_install
        .states
        .insert("whisper:small".into(), SpeechModelState::Downloading(0.64));
    s.speech_install
        .states
        .insert("whisper:turbo".into(), SpeechModelState::Missing);
    s.app_notes
        .apps
        .insert("Outlook".into(), vec!["Sign emails with -- Alex".into()]);
    s.app_notes.running_apps = vec!["Microsoft Edge".into(), "Outlook".into(), "Notepad".into()];
    s.app_notes.draft_app = "Notepad".into();
    s
}

/// Renders a crisp `700x520` Settings RGBA image and returns its layout hit-regions.
pub fn render_settings_rgba(state: &SettingsState, theme: ThemeMode) -> (RgbaImage, SettingsLayout) {
    render_settings_rgba_scaled(state, theme, 1.0)
}

/// Renders a HiDPI Settings RGBA image at `scale` (clamped to `1.0..=4.0`) while keeping
/// `SettingsLayout` (`HitRegion`s and `content_height`) in logical `700x520` DIPs.
pub fn render_settings_rgba_scaled(state: &SettingsState, theme: ThemeMode, scale: f32) -> (RgbaImage, SettingsLayout) {
    let scale = if scale.is_finite() { scale.clamp(1.0, 4.0) } else { 1.0 };
    let p = Palette::for_theme(theme);
    let mut canvas = Canvas::new_scaled(SETTINGS_WINDOW_WIDTH, SETTINGS_WINDOW_HEIGHT, scale, p.form_backdrop);
    let mut layout = SettingsLayout::default();

    let w = SETTINGS_WINDOW_WIDTH as f32;
    let h = SETTINGS_WINDOW_HEIGHT as f32;
    let sb = SETTINGS_SIDEBAR_WIDTH as f32;

    // Sidebar backdrop + divider
    canvas.fill_rect(0.0, 0.0, sb, h, p.surface_sunken);
    canvas.fill_rect(sb, 0.0, 1.0, h, p.hairline);

    // Sidebar top brand header
    canvas.draw_drop_mark(16.0, 16.0, 16.0, &p);
    canvas.draw_text(
        38.0,
        18.0,
        "Settings",
        type_scale::HEADLINE,
        FontWeight::Semibold,
        false,
        p.ink,
    );

    // 7 sidebar navigation rows
    for (idx, pane) in SettingsPane::ALL.iter().copied().enumerate() {
        let ry = 50.0 + idx as f32 * 34.0;
        let row_rect = Rect::new(10.0, ry, sb - 20.0, 30.0);
        layout.hit_regions.push(HitRegion {
            id: format!("pane:{}", pane.slug()),
            rect: row_rect,
        });
        let selected = state.pane == pane;
        if selected {
            canvas.fill_rounded_rect(row_rect, 7.0, p.canopy_soft);
            canvas.fill_rounded_rect(Rect::new(row_rect.x, row_rect.y + 6.0, 3.0, 18.0), 1.5, p.canopy);
        }
        let badge = Rect::new(row_rect.x + 8.0, row_rect.y + 5.0, 20.0, 20.0);
        canvas.fill_rounded_rect(badge, 5.0, pane.badge_color(&p));
        canvas.draw_sidebar_icon(pane, badge.x, badge.y, 20.0, Rgba::WHITE);
        canvas.draw_text(
            badge.x + 28.0,
            row_rect.y + 8.5,
            pane.title(),
            type_scale::BODY,
            if selected {
                FontWeight::Semibold
            } else {
                FontWeight::Regular
            },
            false,
            if selected { p.ink } else { p.ink2 },
        );
    }

    // Sidebar bottom version caption
    canvas.draw_text(
        18.0,
        h - 24.0,
        &format!("Freefall v{}", state.app_version),
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink3,
    );

    // Detail pane header
    let dx = sb + 20.0;
    let dw = w - sb - 40.0; // 490 px
    canvas.draw_text(
        dx,
        16.0,
        state.pane.title(),
        type_scale::TITLE,
        FontWeight::Semibold,
        false,
        p.ink,
    );
    canvas.fill_rect(sb + 1.0, 44.0, w - sb - 1.0, 1.0, p.hairline);

    // Detail pane scrollable viewport
    let viewport = Rect::new(sb + 1.0, 46.0, w - sb - 2.0, h - 48.0);
    canvas.set_clip(Some(viewport));
    let start_y = 54.0 - state.scroll_offset;
    let end_y = match state.pane {
        SettingsPane::General => draw_general_pane(&mut canvas, state, &p, dx, start_y, dw, &mut layout),
        SettingsPane::Voice => draw_voice_pane(&mut canvas, state, &p, dx, start_y, dw, &mut layout),
        SettingsPane::Models => draw_models_pane(&mut canvas, state, &p, dx, start_y, dw, &mut layout),
        SettingsPane::Safety => draw_safety_pane(&mut canvas, state, &p, dx, start_y, dw, &mut layout),
        SettingsPane::Shortcuts => draw_shortcuts_pane(&mut canvas, state, &p, dx, start_y, dw, &mut layout),
        SettingsPane::Privacy => draw_privacy_pane(&mut canvas, state, &p, dx, start_y, dw, &mut layout),
        SettingsPane::About => draw_about_pane(&mut canvas, state, &p, dx, start_y, dw, &mut layout),
    };
    layout.content_height = (end_y - start_y).max(0.0);

    // Subtle scrollbar when content exceeds viewport height
    if layout.content_height > viewport.h {
        let track_h = viewport.h - 12.0;
        let thumb_h = ((viewport.h / layout.content_height) * track_h).clamp(28.0, track_h);
        let max_scroll = (layout.content_height - viewport.h).max(1.0);
        let ratio = (state.scroll_offset / max_scroll).clamp(0.0, 1.0);
        let thumb_y = viewport.y + 6.0 + ratio * (track_h - thumb_h);
        canvas.fill_rounded_rect(Rect::new(w - 8.0, thumb_y, 4.0, thumb_h), 2.0, p.ink3.with_alpha(0.35));
    }

    canvas.set_clip(None);

    // Confirmation dialog overlay when removing per-app notes
    if let Some(app) = &state.app_notes.remove_notes_app {
        draw_remove_notes_dialog(&mut canvas, app, &p, w, h, &mut layout);
    }

    // Subtle hover highlight on hovered control (zero pixel diff when hover_id is None).
    if let Some(hover_id) = state.hover_id.as_deref()
        && let Some(r) = layout.rect_of(hover_id)
    {
        let rad = (r.h * 0.30).min(7.0);
        canvas.fill_rounded_rect(r, rad, p.canopy.with_alpha(0.08));
        canvas.stroke_rounded_rect(r, rad, 1.0, p.canopy.with_alpha(0.45));
    }

    // Subtle outer window hairline
    canvas.stroke_rounded_rect(Rect::new(0.5, 0.5, w - 1.0, h - 1.0), radius::WINDOW, 1.0, p.hairline);

    (canvas.into_image(), layout)
}

/// Renders a crisp `700x520` Light or Dark PNG of the chosen Settings pane.
pub fn render_settings_shot(pane: SettingsPane, theme: ThemeMode) -> Vec<u8> {
    let state = sample_settings_state(pane);
    let (img, _) = render_settings_rgba(&state, theme);
    img.to_png()
}

// ---------------------------------------------------------------------------
// Per-Pane Renderers (7 Panes)
// ---------------------------------------------------------------------------

fn draw_section_header(canvas: &mut Canvas, p: &Palette, x: f32, y: f32, title: &str) -> f32 {
    canvas.draw_text(
        x + 4.0,
        y,
        title,
        type_scale::CAPTION,
        FontWeight::Medium,
        false,
        p.ink3,
    );
    y + 15.0
}

fn draw_card_frame(canvas: &mut Canvas, p: &Palette, rect: Rect) {
    canvas.fill_rounded_rect(rect, radius::CARD, p.surface);
    canvas.stroke_rounded_rect(rect, radius::CARD, 1.0, p.hairline);
}

fn draw_row_divider(canvas: &mut Canvas, p: &Palette, x: f32, y: f32, w: f32) {
    canvas.fill_rect(x + 12.0, y, w - 24.0, 1.0, p.hairline);
}

fn draw_general_pane(
    c: &mut Canvas,
    s: &SettingsState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    // 1. Behaviour
    y = draw_section_header(c, p, x, y, "Behaviour");
    let card1 = Rect::new(x, y, w, 134.0);
    draw_card_frame(c, p, card1);

    // Input mode row
    let mut ry = y + 7.0;
    c.draw_text(
        x + 12.0,
        ry + 5.0,
        "Input mode",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let seg_rect = Rect::new(x + w - 318.0, ry, 306.0, 25.0);
    c.draw_mode_segments(seg_rect, s.mode, s.drive_consent, p, layout);

    ry += 31.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    // Speed slider row
    c.draw_text(
        x + 12.0,
        ry + 1.0,
        "Speed",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text(
        x + w - 236.0,
        ry + 2.0,
        "Careful",
        type_scale::CAPTION,
        FontWeight::Medium,
        false,
        p.ink3,
    );
    let slider = Rect::new(x + w - 186.0, ry + 2.0, 134.0, 14.0);
    c.draw_slider(slider, s.speed as f32, p);
    layout.hit_regions.push(HitRegion {
        id: "general:speed".into(),
        rect: slider,
    });
    c.draw_text(
        x + w - 42.0,
        ry + 2.0,
        "Fast",
        type_scale::CAPTION,
        FontWeight::Medium,
        false,
        p.ink3,
    );
    c.draw_text(
        x + 12.0,
        ry + 17.0,
        "Careful waits for the screen to settle after every step.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    ry += 33.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Show the buddy",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw1 = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw1, s.show_buddy, p);
    layout.hit_regions.push(HitRegion {
        id: "general:show_buddy".into(),
        rect: sw1,
    });

    ry += 25.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Follow my cursor when idle",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw2 = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw2, s.follow_cursor, p);
    layout.hit_regions.push(HitRegion {
        id: "general:follow_cursor".into(),
        rect: sw2,
    });

    y = card1.bottom() + 9.0;

    // 2. Drawing on screen
    y = draw_section_header(c, p, x, y, "Drawing on screen");
    let card2 = Rect::new(x, y, w, 114.0);
    draw_card_frame(c, p, card2);
    ry = y + 7.0;
    c.draw_text(
        x + 12.0,
        ry,
        "Let Freefall draw on my screen",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text_truncated(
        x + 12.0,
        ry + 15.0,
        w - 68.0,
        "Boxes, arrows, steps and notes. Esc clears them; click to dismiss.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    let sw3 = Rect::new(x + w - 44.0, ry + 4.0, 32.0, 19.0);
    c.draw_switch(sw3, s.drawing_on, p);
    layout.hit_regions.push(HitRegion {
        id: "general:drawing_on".into(),
        rect: sw3,
    });

    ry += 35.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 7.0;
    c.draw_text(
        x + 12.0,
        ry,
        "Let the model see its drawings",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text_truncated(
        x + 12.0,
        ry + 15.0,
        w - 68.0,
        "Included in screenshots in full-screen mode; never in Private mode.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    let sw4 = Rect::new(x + w - 44.0, ry + 4.0, 32.0, 19.0);
    c.draw_switch(sw4, s.drawings_visible, p);
    layout.hit_regions.push(HitRegion {
        id: "general:drawings_visible".into(),
        rect: sw4,
    });

    ry += 35.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Pointer speed",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let ps_rect = Rect::new(x + w - 222.0, ry, 210.0, 23.0);
    let ps_labels = [
        ("Slow", s.cursor_speed == BuddySpeed::Slow),
        ("Normal", s.cursor_speed == BuddySpeed::Normal),
        ("Fast", s.cursor_speed == BuddySpeed::Fast),
    ];
    c.draw_segmented_control(ps_rect, &ps_labels, p, "general:cursor_speed", layout);

    y = card2.bottom() + 9.0;

    // 3. Startup, Safety summary & Brain
    y = draw_section_header(c, p, x, y, "Startup & Brain");
    let card3 = Rect::new(x, y, w, 128.0);
    draw_card_frame(c, p, card3);
    ry = y + 7.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Launch at sign-in (HKCU\\...\\Run)",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw5 = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw5, s.launch_at_sign_in, p);
    layout.hit_regions.push(HitRegion {
        id: "general:launch_at_sign_in".into(),
        rect: sw5,
    });

    ry += 26.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Safety",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let safety_summary = format!(
        "Confirm {} · {} s · Drive {} · Esc twice",
        if s.confirm_risky { "on" } else { "quit only" },
        s.countdown_s,
        if s.drive_consent { "allowed" } else { "off" }
    );
    c.draw_text_truncated(
        x + 84.0,
        ry + 3.0,
        w - 96.0,
        &safety_summary,
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    ry += 25.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Start the brain automatically",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw6 = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw6, s.auto_start_brain, p);
    layout.hit_regions.push(HitRegion {
        id: "general:auto_start_brain".into(),
        rect: sw6,
    });

    ry += 26.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.fill_circle(x + 16.0, ry + 11.0, 3.5, s.brain_status.dot_color(p));
    c.draw_text(
        x + 25.0,
        ry + 5.0,
        s.brain_status.label(),
        type_scale::CAPTION,
        FontWeight::Medium,
        false,
        p.ink2,
    );
    let url_rect = Rect::new(x + 108.0, ry, 206.0, 22.0);
    let url_focused = s.focused_field == Some(SettingsTextField::BrainUrl);
    c.draw_text_field_interactive(
        url_rect,
        &s.brain_url,
        "",
        true,
        url_focused,
        url_focused && s.field_selected_all,
        p,
    );
    layout.hit_regions.push(HitRegion {
        id: "general:brain_url".into(),
        rect: url_rect,
    });
    let log_btn = Rect::new(x + 322.0, ry, 72.0, 22.0);
    c.draw_button(log_btn, "brain.log", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "general:open_brain_log".into(),
        rect: log_btn,
    });
    let ob_btn = Rect::new(x + w - 90.0, ry, 78.0, 22.0);
    c.draw_button(ob_btn, "Onboarding", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "general:run_onboarding".into(),
        rect: ob_btn,
    });

    card3.bottom() + 10.0
}

fn draw_voice_pane(
    c: &mut Canvas,
    s: &SettingsState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    // 1. Microphone & Audio Level
    y = draw_section_header(c, p, x, y, "Microphone");
    let card1 = Rect::new(x, y, w, 78.0);
    draw_card_frame(c, p, card1);
    let mut ry = y + 6.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Microphone",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let mic_name = microphone_label(s.microphone_uid.as_deref(), &s.microphones);
    let mic_picker = Rect::new(x + 122.0, ry, w - 134.0, 22.0);
    c.draw_picker(mic_picker, &mic_name, p);
    layout.hit_regions.push(HitRegion {
        id: "voice:microphone".into(),
        rect: mic_picker,
    });

    ry += 27.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.draw_text(
        x + 12.0,
        ry + 3.0,
        "Level",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let level_rect = Rect::new(x + 68.0, ry + 5.0, 148.0, 10.0);
    c.draw_level_bar(level_rect, if s.mic_testing { s.mic_level } else { 0.0 }, p);
    c.draw_text(
        x + 224.0,
        ry + 4.0,
        "24 kHz mono, 40 ms",
        type_scale::MONO,
        FontWeight::Regular,
        true,
        p.ink3,
    );
    let test_btn = Rect::new(x + w - 76.0, ry - 1.0, 64.0, 20.0);
    c.draw_button(test_btn, if s.mic_testing { "Stop" } else { "Test" }, false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "voice:mic_test".into(),
        rect: test_btn,
    });

    ry += 23.0;
    c.draw_text_truncated(
        x + 12.0,
        ry,
        w - 24.0,
        "Opens only while holding Push-to-talk or when Live mode is active.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    y = card1.bottom() + 8.0;

    // 2. Push-to-talk, Live & Language
    y = draw_section_header(c, p, x, y, "Speech to text & Live");
    let card2 = Rect::new(x, y, w, 82.0);
    draw_card_frame(c, p, card2);
    ry = y + 6.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Voice stays on this computer",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw_loc = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw_loc, s.voice_local, p);
    layout.hit_regions.push(HitRegion {
        id: "voice:voice_local".into(),
        rect: sw_loc,
    });

    ry += 25.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 5.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Live provider",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let live_label = if s.live_blocked_by_local_voice() {
        "Off (local voice active)"
    } else {
        LIVE_PROVIDERS
            .iter()
            .find(|(k, _)| *k == s.live_provider)
            .map(|(_, v)| *v)
            .unwrap_or(s.live_provider.as_str())
    };
    let live_picker = Rect::new(x + 122.0, ry, 180.0, 21.0);
    c.draw_picker(live_picker, live_label, p);
    layout.hit_regions.push(HitRegion {
        id: "voice:live_provider".into(),
        rect: live_picker,
    });
    let lang_rect = Rect::new(x + 310.0, ry, w - 322.0, 21.0);
    let lang_focused = s.focused_field == Some(SettingsTextField::SttLanguage);
    if lang_focused {
        c.draw_text_field_interactive(
            lang_rect,
            &s.stt_language,
            "auto / en / zh",
            true,
            true,
            s.field_selected_all,
            p,
        );
    } else {
        let lang_name = STT_LANGUAGES
            .iter()
            .find(|(code, _)| *code == s.stt_language)
            .map(|(_, name)| *name)
            .unwrap_or_else(|| {
                if s.stt_language.is_empty() {
                    "Detect automatically"
                } else {
                    s.stt_language.as_str()
                }
            });
        c.draw_picker(lang_rect, lang_name, p);
    }
    layout.hit_regions.push(HitRegion {
        id: "voice:stt_language".into(),
        rect: lang_rect,
    });

    ry += 26.0;
    c.draw_text_truncated(
        x + 12.0,
        ry,
        w - 24.0,
        "Live mode streams audio to its provider and stays off while local STT is selected.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    y = card2.bottom() + 8.0;

    // 3. On-device speech models (all 4 models visible!)
    y = draw_section_header(c, p, x, y, "On-device speech models");
    let card3 = Rect::new(x, y, w, 114.0);
    draw_card_frame(c, p, card3);
    ry = y + 5.0;
    for (idx, m) in LOCAL_SPEECH_MODELS.iter().enumerate() {
        if idx > 0 {
            draw_row_divider(c, p, x, ry, w);
            ry += 4.0;
        }
        let st = s.speech_install.state(m.id);
        c.draw_text(
            x + 12.0,
            ry + 3.0,
            m.name,
            type_scale::BODY,
            FontWeight::Medium,
            false,
            p.ink,
        );
        c.draw_text(
            x + 152.0,
            ry + 4.0,
            m.size,
            type_scale::CAPTION,
            FontWeight::Regular,
            false,
            p.ink3,
        );
        match st {
            SpeechModelState::Ready => {
                if s.speech_model == m.id {
                    c.draw_text(
                        x + w - 128.0,
                        ry + 4.0,
                        "In use",
                        type_scale::CAPTION,
                        FontWeight::Semibold,
                        false,
                        p.landed,
                    );
                } else {
                    let sel = Rect::new(x + w - 134.0, ry, 54.0, 19.0);
                    c.draw_button(sel, "Use", false, false, p);
                    layout.hit_regions.push(HitRegion {
                        id: format!("voice:select_model:{}", m.id),
                        rect: sel,
                    });
                }
                let rem = Rect::new(x + w - 74.0, ry, 62.0, 19.0);
                c.draw_button(rem, "Remove", false, false, p);
                layout.hit_regions.push(HitRegion {
                    id: format!("voice:remove_model:{}", m.id),
                    rect: rem,
                });
            }
            SpeechModelState::Downloading(prog) => {
                let bar = Rect::new(x + w - 196.0, ry + 6.0, 88.0, 8.0);
                c.draw_progress_bar(bar, prog as f32, p);
                c.draw_text(
                    x + w - 102.0,
                    ry + 4.0,
                    &format!("{}%", (prog * 100.0).round() as i32),
                    type_scale::MONO,
                    FontWeight::Regular,
                    true,
                    p.ink2,
                );
                let cancel = Rect::new(x + w - 64.0, ry, 52.0, 19.0);
                c.draw_button(cancel, "Cancel", false, false, p);
                layout.hit_regions.push(HitRegion {
                    id: "voice:cancel_download".into(),
                    rect: cancel,
                });
            }
            SpeechModelState::Missing | SpeechModelState::Failed(_) => {
                let dl = Rect::new(x + w - 84.0, ry, 72.0, 19.0);
                c.draw_button(dl, "Download", false, false, p);
                layout.hit_regions.push(HitRegion {
                    id: format!("voice:download_model:{}", m.id),
                    rect: dl,
                });
            }
            SpeechModelState::Checking | SpeechModelState::Unavailable => {
                c.draw_text(
                    x + w - 84.0,
                    ry + 4.0,
                    "Checking...",
                    type_scale::CAPTION,
                    FontWeight::Regular,
                    false,
                    p.ink3,
                );
            }
        }
        ry += 23.0;
    }
    y = card3.bottom() + 8.0;

    // 4. Spoken replies (TTS)
    y = draw_section_header(c, p, x, y, "Spoken replies (TTS)");
    let card4 = Rect::new(x, y, w, 68.0);
    draw_card_frame(c, p, card4);
    ry = y + 7.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Speak replies",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let tts_mode = s.tts_mode();
    let tts_seg = Rect::new(x + w - 214.0, ry, 202.0, 23.0);
    let tts_opts = [
        ("System", tts_mode == TtsMode::System),
        ("OpenAI", tts_mode == TtsMode::OpenAi),
        ("Off", tts_mode == TtsMode::Off),
    ];
    c.draw_segmented_control(tts_seg, &tts_opts, p, "voice:tts_mode", layout);

    ry += 28.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 6.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Voice",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let voice_display = if s.voice_name.is_empty() {
        "Default".into()
    } else if s.voice_engine == TtsEngine::System {
        s.system_voices
            .iter()
            .find(|(id, _)| *id == s.voice_name)
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| s.voice_name.clone())
    } else {
        s.voice_name.clone()
    };
    let voice_picker = Rect::new(x + 64.0, ry, 174.0, 21.0);
    c.draw_picker(voice_picker, &voice_display, p);
    layout.hit_regions.push(HitRegion {
        id: "voice:voice_name".into(),
        rect: voice_picker,
    });
    c.draw_text(
        x + 246.0,
        ry + 4.0,
        "Rate",
        type_scale::CAPTION,
        FontWeight::Medium,
        false,
        p.ink3,
    );
    let rate_slider = Rect::new(x + 280.0, ry + 4.0, 108.0, 14.0);
    c.draw_slider(rate_slider, s.voice_rate as f32, p);
    layout.hit_regions.push(HitRegion {
        id: "voice:voice_rate".into(),
        rect: rate_slider,
    });
    let play_btn = Rect::new(x + w - 92.0, ry, 80.0, 21.0);
    c.draw_button(play_btn, "Play test", false, !s.voice_on, p);
    layout.hit_regions.push(HitRegion {
        id: "voice:play_test".into(),
        rect: play_btn,
    });

    card4.bottom() + 10.0
}

fn draw_models_pane(
    c: &mut Canvas,
    s: &SettingsState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    // 1. Planner, Decision & Live Models
    y = draw_section_header(c, p, x, y, "Models");
    let presets = model_presets_for_provider(&s.provider);
    let card1_h = if presets.is_empty() { 166.0 } else { 190.0 };
    let card1 = Rect::new(x, y, w, card1_h);
    draw_card_frame(c, p, card1);
    let mut ry = y + 8.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Planner",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let provider_picker = Rect::new(x + 132.0, ry, 126.0, 23.0);
    c.draw_picker(provider_picker, &s.provider, p);
    layout.hit_regions.push(HitRegion {
        id: "models:provider".into(),
        rect: provider_picker,
    });
    let model_rect = Rect::new(x + 266.0, ry, w - 278.0, 23.0);
    let model_focused = s.focused_field == Some(SettingsTextField::Model);
    c.draw_text_field_interactive(
        model_rect,
        &s.model,
        "model id",
        true,
        model_focused,
        model_focused && s.field_selected_all,
        p,
    );
    layout.hit_regions.push(HitRegion {
        id: "models:model".into(),
        rect: model_rect,
    });

    if !presets.is_empty() {
        ry += 28.0;
        c.draw_text(
            x + 12.0,
            ry + 4.0,
            "Presets",
            type_scale::CAPTION,
            FontWeight::Medium,
            false,
            p.ink3,
        );
        let mut cx = x + 70.0;
        let max_right = x + w - 12.0;
        let chip_sz = 10.0;
        let chip_h = 19.0;
        for &preset in presets {
            let is_active = s.model == preset;
            let weight = if is_active {
                FontWeight::Semibold
            } else {
                FontWeight::Medium
            };
            let tw = measure_text(preset, chip_sz, weight, false);
            let avail = max_right - cx;
            if avail < 28.0 {
                break;
            }
            let chip_w = (tw + 14.0).min(avail);
            let chip_rect = Rect::new(cx, ry, chip_w, chip_h);
            if is_active {
                c.fill_rounded_rect(chip_rect, chip_h * 0.5, p.canopy_soft);
                c.stroke_rounded_rect(chip_rect, chip_h * 0.5, 1.0, p.canopy);
            } else {
                c.fill_rounded_rect(chip_rect, chip_h * 0.5, p.surface_sunken);
                c.stroke_rounded_rect(chip_rect, chip_h * 0.5, 0.8, p.hairline_strong);
            }
            c.draw_text_truncated(
                chip_rect.x + 7.0,
                chip_rect.y + (chip_h - chip_sz) * 0.5,
                (chip_rect.w - 14.0).max(8.0),
                preset,
                chip_sz,
                weight,
                false,
                if is_active { p.canopy } else { p.ink2 },
            );
            layout.hit_regions.push(HitRegion {
                id: format!("models:preset:{preset}"),
                rect: chip_rect,
            });
            cx += chip_w + 6.0;
        }
        ry += 25.0;
    } else {
        ry += 29.0;
    }
    c.draw_text_truncated(
        x + 12.0,
        ry,
        w - 24.0,
        &s.model_picks_note,
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    ry += 18.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 7.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Decision (--decider)",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let decider_picker_label = if s.decider_model.is_empty() {
        "Default"
    } else if s.decider_model.eq_ignore_ascii_case("local") {
        "local"
    } else {
        "Custom"
    };
    let decider_picker = Rect::new(x + 158.0, ry, 92.0, 22.0);
    c.draw_picker(decider_picker, decider_picker_label, p);
    layout.hit_regions.push(HitRegion {
        id: "models:decider".into(),
        rect: decider_picker,
    });
    let decider_label = if s.decider_model.is_empty() {
        "Default (OpenAI Decisions / local)"
    } else {
        s.decider_model.as_str()
    };
    let decider_rect = Rect::new(x + 256.0, ry, w - 268.0, 22.0);
    let decider_focused = s.focused_field == Some(SettingsTextField::DeciderModel);
    c.draw_text_field_interactive(
        decider_rect,
        if decider_focused {
            &s.decider_model
        } else {
            decider_label
        },
        "Default (OpenAI Decisions / local)",
        true,
        decider_focused,
        decider_focused && s.field_selected_all,
        p,
    );
    layout.hit_regions.push(HitRegion {
        id: "models:decider_model".into(),
        rect: decider_rect,
    });

    ry += 30.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 7.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Live model",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text_field(Rect::new(x + 158.0, ry, w - 170.0, 22.0), &s.live_provider, "", true, p);

    ry += 30.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 7.0;
    c.draw_text(
        x + 12.0,
        ry + 3.0,
        "Use my ChatGPT plan",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.fill_circle(
        x + 172.0,
        ry + 10.0,
        3.5,
        if s.chatgpt_sign_in.usable() { p.landed } else { p.ink3 },
    );
    c.draw_text_truncated(
        x + 182.0,
        ry + 4.0,
        w - 308.0,
        s.chatgpt_sign_in.summary(),
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    let refresh_btn = Rect::new(x + w - 118.0, ry, 64.0, 20.0);
    c.draw_button(refresh_btn, "Refresh", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "models:check_chatgpt".into(),
        rect: refresh_btn,
    });
    let chatgpt_sw = Rect::new(x + w - 44.0, ry + 1.0, 32.0, 19.0);
    c.draw_switch(chatgpt_sw, s.use_chatgpt_plan(), p);
    layout.hit_regions.push(HitRegion {
        id: "models:use_chatgpt".into(),
        rect: chatgpt_sw,
    });

    y = card1.bottom() + 12.0;

    // 2. API keys (Windows Credential Manager)
    y = draw_section_header(c, p, x, y, "API keys (Windows Credential Manager)");
    let card2 = Rect::new(x, y, w, 120.0);
    draw_card_frame(c, p, card2);
    ry = y + 8.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Account",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let account_picker = Rect::new(x + 104.0, ry, w - 116.0, 23.0);
    c.draw_picker(account_picker, &s.key_account, p);
    layout.hit_regions.push(HitRegion {
        id: "models:key_account".into(),
        rect: account_picker,
    });

    ry += 30.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 7.0;
    if s.has_saved_key(&s.key_account) && !s.key_draft.replacing {
        c.fill_circle(x + 18.0, ry + 11.0, 4.0, p.landed);
        c.draw_text(
            x + 28.0,
            ry + 4.0,
            "Saved in Windows Credential Manager",
            type_scale::BODY,
            FontWeight::Regular,
            false,
            p.ink,
        );
        let rep = Rect::new(x + w - 148.0, ry, 66.0, 22.0);
        c.draw_button(rep, "Replace", false, false, p);
        layout.hit_regions.push(HitRegion {
            id: "models:replace_key".into(),
            rect: rep,
        });
        let rem = Rect::new(x + w - 76.0, ry, 64.0, 22.0);
        c.draw_button(rem, "Remove", false, false, p);
        layout.hit_regions.push(HitRegion {
            id: "models:remove_key".into(),
            rect: rem,
        });
    } else {
        let masked = s.key_draft.masked_display();
        let api_key_rect = Rect::new(x + 12.0, ry, w - 92.0, 22.0);
        let key_focused = s.focused_field == Some(SettingsTextField::ApiKey);
        c.draw_text_field_interactive(
            api_key_rect,
            &masked,
            "Paste API key (masked, never logged)",
            true,
            key_focused,
            key_focused && s.field_selected_all,
            p,
        );
        layout.hit_regions.push(HitRegion {
            id: "models:api_key".into(),
            rect: api_key_rect,
        });
        let save = Rect::new(x + w - 72.0, ry, 60.0, 22.0);
        c.draw_button(save, "Save", true, !s.key_draft.can_save(), p);
        layout.hit_regions.push(HitRegion {
            id: "models:save_key".into(),
            rect: save,
        });
    }

    ry += 30.0;
    let feedback = if s.key_draft.save_failed {
        ("Could not save to Windows Credential Manager. Try again.", p.cutaway)
    } else if let Some(v) = s.key_draft.verdict {
        let col = match v {
            KeyCheckVerdict::Valid => p.landed,
            KeyCheckVerdict::Limited | KeyCheckVerdict::NotVerified => p.hold,
            KeyCheckVerdict::Refused | KeyCheckVerdict::Unreachable => p.cutaway,
        };
        (v.message(), col)
    } else {
        (
            "Keys stay in Credential Manager (ai.freefall.app) and pass only to the local brain env.",
            p.ink2,
        )
    };
    c.draw_text_wrapped(
        x + 12.0,
        ry,
        w - 24.0,
        14.0,
        2,
        feedback.0,
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        feedback.1,
    );

    y = card2.bottom() + 12.0;

    // 3. Local & custom base URLs
    y = draw_section_header(c, p, x, y, "Local & custom base URLs");
    let card3 = Rect::new(x, y, w, 72.0);
    draw_card_frame(c, p, card3);
    ry = y + 8.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Local (Ollama)",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let local_url_rect = Rect::new(x + 132.0, ry, w - 144.0, 22.0);
    let local_url_focused = s.focused_field == Some(SettingsTextField::LocalBaseUrl);
    c.draw_text_field_interactive(
        local_url_rect,
        &s.local_base_url,
        "",
        true,
        local_url_focused,
        local_url_focused && s.field_selected_all,
        p,
    );
    layout.hit_regions.push(HitRegion {
        id: "models:local_base_url".into(),
        rect: local_url_rect,
    });

    ry += 30.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 7.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Custom base URL",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let custom_url_rect = Rect::new(x + 132.0, ry, w - 144.0, 22.0);
    let custom_url_focused = s.focused_field == Some(SettingsTextField::CustomBaseUrl);
    c.draw_text_field_interactive(
        custom_url_rect,
        &s.custom_base_url,
        "Optional https:// gateway URL",
        true,
        custom_url_focused,
        custom_url_focused && s.field_selected_all,
        p,
    );
    layout.hit_regions.push(HitRegion {
        id: "models:custom_base_url".into(),
        rect: custom_url_rect,
    });

    card3.bottom() + 14.0
}

fn draw_safety_pane(
    c: &mut Canvas,
    s: &SettingsState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    y = draw_section_header(c, p, x, y, "Safety");
    let card = Rect::new(x, y, w, 294.0);
    draw_card_frame(c, p, card);

    let mut ry = y + 12.0;
    c.draw_text(
        x + 12.0,
        ry,
        "Ask before sending, deleting, paying or entering a password",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text_truncated(
        x + 12.0,
        ry + 18.0,
        w - 68.0,
        "Off: Freefall asks only before quitting an app or closing a window or tab.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    let sw_confirm = Rect::new(x + w - 44.0, ry + 5.0, 32.0, 19.0);
    c.draw_switch(sw_confirm, s.confirm_risky, p);
    layout.hit_regions.push(HitRegion {
        id: "safety:confirm_risky".into(),
        rect: sw_confirm,
    });

    ry += 44.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;
    c.draw_text(
        x + 12.0,
        ry,
        "Countdown",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text(
        x + w - 118.0,
        ry + 1.0,
        &format!("{} s", s.countdown_s),
        type_scale::MONO_STRONG,
        FontWeight::Semibold,
        true,
        p.ink2,
    );
    let stepper = Rect::new(x + w - 74.0, ry - 2.0, 62.0, 22.0);
    c.draw_stepper(stepper, p, layout);
    c.draw_text_truncated(
        x + 12.0,
        ry + 22.0,
        w - 24.0,
        "How long a confirmation waits (1-10 s). If you don't choose Now, Freefall skips it.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    ry += 48.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;
    c.draw_text(
        x + 12.0,
        ry,
        "Allow Drive mode",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text_truncated(
        x + 12.0,
        ry + 18.0,
        w - 68.0,
        "Drive uses your real mouse and keyboard. Press Esc twice to stop.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    let sw_drive = Rect::new(x + w - 44.0, ry + 5.0, 32.0, 19.0);
    c.draw_switch(sw_drive, s.drive_consent, p);
    layout.hit_regions.push(HitRegion {
        id: "safety:drive_consent".into(),
        rect: sw_drive,
    });

    ry += 46.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 12.0;
    c.draw_text(
        x + 12.0,
        ry,
        "Stop",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    c.draw_text(
        x + w - 148.0,
        ry,
        "Esc twice, always on",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    ry += 32.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Pointer tolerance",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let tol_rect = Rect::new(x + w - 242.0, ry, 230.0, 24.0);
    let tol_opts = [
        ("Sensitive", s.pointer_tolerance == PointerTolerance::Sensitive),
        ("Normal", s.pointer_tolerance == PointerTolerance::Standard),
        ("Assistive", s.pointer_tolerance == PointerTolerance::Assistive),
    ];
    c.draw_segmented_control(tol_rect, &tol_opts, p, "safety:pointer_tolerance", layout);
    c.draw_text_wrapped(
        x + 12.0,
        ry + 30.0,
        w - 24.0,
        14.0,
        2,
        &format!("{} Used in Drive and Dry-run.", s.pointer_tolerance.note()),
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    card.bottom() + 14.0
}

fn draw_shortcuts_pane(
    c: &mut Canvas,
    s: &SettingsState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    y = draw_section_header(c, p, x, y, "Keys");
    let card = Rect::new(x, y, w, 326.0);
    draw_card_frame(c, p, card);

    let mut ry = y + 10.0;
    // 1. Talk
    ry = draw_shortcut_slot_row(c, s, ShortcutSlot::Talk, p, x, ry, w, layout);
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;
    // 2. Open Freefall
    ry = draw_shortcut_slot_row(c, s, ShortcutSlot::Open, p, x, ry, w, layout);
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;
    // 3. Stop everything (always on)
    c.draw_text(
        x + 12.0,
        ry + 3.0,
        "Stop everything",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let esc_esc_w = (measure_text("Esc Esc", type_scale::MONO, FontWeight::Regular, true) + 14.0).max(40.0);
    c.draw_keycap(x + w - 12.0 - esc_esc_w, ry, "Esc Esc", false, p);
    ry += 32.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;
    // 4. Also stop with
    ry = draw_shortcut_slot_row(c, s, ShortcutSlot::Stop, p, x, ry, w, layout);
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;
    // 5. Confirm / cancel
    c.draw_text(
        x + 12.0,
        ry + 3.0,
        "Confirm / cancel",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let esc_w = (measure_text("Esc", type_scale::MONO, FontWeight::Regular, true) + 14.0).max(40.0);
    let ret_w = (measure_text("Return", type_scale::MONO, FontWeight::Regular, true) + 14.0).max(40.0);
    c.draw_keycap(x + w - 12.0 - esc_w, ry, "Esc", false, p);
    c.draw_keycap(x + w - 18.0 - esc_w - ret_w, ry, "Return", false, p);
    ry += 32.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 10.0;

    // Esc-twice invariant + Windows IME & reserved-shortcut footer note + Reset button
    c.draw_text_wrapped(
        x + 12.0,
        ry,
        w - 24.0,
        14.0,
        2,
        "Esc twice always stops everything and cannot be changed. Shortcuts Windows already uses are refused.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    ry += 34.0;
    let reset_btn = Rect::new(x + 12.0, ry, 126.0, 24.0);
    c.draw_button(reset_btn, "Reset defaults", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "shortcuts:reset_defaults".into(),
        rect: reset_btn,
    });

    card.bottom() + 14.0
}

#[allow(clippy::too_many_arguments)]
fn draw_shortcut_slot_row(
    c: &mut Canvas,
    s: &SettingsState,
    slot: ShortcutSlot,
    p: &Palette,
    x: f32,
    y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    let recording = s.recorder.is_recording(slot);
    let current = s.shortcut_for(slot);
    let keycap_text = if recording {
        "Press keys".into()
    } else {
        current.map(Shortcut::display).unwrap_or_else(|| "None".into())
    };
    c.draw_text(
        x + 12.0,
        y + 3.0,
        slot.label(),
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );

    let mut right_edge = x + w - 12.0;
    if slot.clearable() && current.is_some() && !recording {
        let rem = Rect::new(right_edge - 62.0, y, 62.0, 21.0);
        c.draw_button(rem, "Remove", false, false, p);
        layout.hit_regions.push(HitRegion {
            id: format!("shortcuts:clear:{slot:?}"),
            rect: rem,
        });
        right_edge -= 68.0;
    }
    let chg = Rect::new(right_edge - 64.0, y, 64.0, 21.0);
    c.draw_button(chg, if recording { "Cancel" } else { "Record" }, false, false, p);
    layout.hit_regions.push(HitRegion {
        id: format!("shortcuts:record:{slot:?}"),
        rect: chg,
    });
    right_edge -= 70.0;

    let kw = (measure_text(&keycap_text, type_scale::MONO, FontWeight::Regular, true) + 14.0).max(46.0);
    c.draw_keycap(right_edge - kw, y, &keycap_text, recording, p);

    if let Some(conflict) = s.shortcut_conflict(slot) {
        let col = if conflict.blocking { p.cutaway } else { p.hold };
        let used = c.draw_text_wrapped(
            x + 12.0,
            y + 24.0,
            w - 24.0,
            13.5,
            2,
            &conflict.message,
            type_scale::CAPTION,
            FontWeight::Regular,
            false,
            col,
        );
        y + 28.0 + used
    } else {
        y + 30.0
    }
}

fn draw_privacy_pane(
    c: &mut Canvas,
    s: &SettingsState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    // 1. What leaves your computer
    y = draw_section_header(c, p, x, y, "What leaves your computer");
    let card1_h = if s.capture_mode == CaptureMode::App {
        126.0
    } else {
        100.0
    };
    let card1 = Rect::new(x, y, w, card1_h);
    draw_card_frame(c, p, card1);
    let mut ry = y + 8.0;
    c.draw_text(
        x + 12.0,
        ry + 4.0,
        "Share",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let cap_seg = Rect::new(x + w - 294.0, ry, 282.0, 24.0);
    let cap_opts = [
        ("Whole screen", s.capture_mode == CaptureMode::Screen),
        ("Private (one app)", s.capture_mode == CaptureMode::App),
    ];
    c.draw_segmented_control(cap_seg, &cap_opts, p, "privacy:capture_mode", layout);
    ry += 30.0;
    if s.capture_mode == CaptureMode::App {
        c.draw_text(
            x + 12.0,
            ry + 4.0,
            "App to share",
            type_scale::BODY,
            FontWeight::Regular,
            false,
            p.ink,
        );
        let picked = if s.private_app.is_empty() {
            "Pick an app"
        } else {
            s.private_app.as_str()
        };
        let app_picker = Rect::new(x + 124.0, ry, w - 136.0, 22.0);
        c.draw_picker(app_picker, picked, p);
        layout.hit_regions.push(HitRegion {
            id: "privacy:private_app".into(),
            rect: app_picker,
        });
        ry += 28.0;
    }
    c.draw_text_wrapped(
        x + 12.0,
        ry,
        w - 24.0,
        14.0,
        2,
        &s.sending_summary(),
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    ry += 35.0;
    draw_row_divider(c, p, x, ry - 5.0, w);
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Let the model see Freefall",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw_see = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw_see, s.let_model_see_freefall, p);
    layout.hit_regions.push(HitRegion {
        id: "privacy:let_model_see".into(),
        rect: sw_see,
    });
    y = card1.bottom() + 9.0;

    // 2. Memory
    y = draw_section_header(c, p, x, y, "Memory (memory.json)");
    let card2 = Rect::new(x, y, w, 72.0);
    draw_card_frame(c, p, card2);
    ry = y + 7.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Remember recent tasks and preferences",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw_mem = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw_mem, s.memory_enabled, p);
    layout.hit_regions.push(HitRegion {
        id: "privacy:memory_enabled".into(),
        rect: sw_mem,
    });
    ry += 26.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 7.0;
    let mem_text = if s.memory_contents.is_empty() {
        "Nothing remembered yet.".into()
    } else {
        format!(
            "{} preference(s), {} recent task(s) stored locally.",
            s.memory_contents.preferences.len(),
            s.memory_contents.tasks.len()
        )
    };
    c.draw_text_truncated(
        x + 12.0,
        ry + 4.0,
        w - 134.0,
        &mem_text,
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    let clr_btn = Rect::new(x + w - 108.0, ry, 96.0, 22.0);
    c.draw_button(clr_btn, "Clear memory", false, s.memory_contents.is_empty(), p);
    layout.hit_regions.push(HitRegion {
        id: "privacy:clear_memory".into(),
        rect: clr_btn,
    });
    y = card2.bottom() + 9.0;

    // 3. Per-app notes
    y = draw_section_header(c, p, x, y, "Notes for one app");
    let app_rows = s.app_notes.apps.len().max(1);
    let card3_h = 44.0 + app_rows as f32 * 30.0;
    let card3 = Rect::new(x, y, w, card3_h);
    draw_card_frame(c, p, card3);
    ry = y + 8.0;
    if s.app_notes.apps.is_empty() {
        c.draw_text(
            x + 12.0,
            ry + 4.0,
            "No per-app notes yet.",
            type_scale::CAPTION,
            FontWeight::Regular,
            false,
            p.ink3,
        );
        ry += 26.0;
    } else {
        for (app, notes) in &s.app_notes.apps {
            let preview = notes.first().map(String::as_str).unwrap_or("");
            c.draw_text(
                x + 12.0,
                ry + 4.0,
                app,
                type_scale::BODY,
                FontWeight::Medium,
                false,
                p.ink,
            );
            c.draw_text_truncated(
                x + 96.0,
                ry + 5.0,
                w - 224.0,
                preview,
                type_scale::CAPTION,
                FontWeight::Regular,
                false,
                p.ink2,
            );
            let edit_btn = Rect::new(x + w - 122.0, ry, 46.0, 20.0);
            c.draw_button(edit_btn, "Edit", false, s.app_notes.working, p);
            layout.hit_regions.push(HitRegion {
                id: format!("privacy:edit_note:{app}"),
                rect: edit_btn,
            });
            let rem_btn = Rect::new(x + w - 70.0, ry, 58.0, 20.0);
            c.draw_button(rem_btn, "Remove", false, s.app_notes.working, p);
            layout.hit_regions.push(HitRegion {
                id: format!("privacy:remove_notes:{app}"),
                rect: rem_btn,
            });
            ry += 26.0;
            draw_row_divider(c, p, x, ry, w);
            ry += 6.0;
        }
    }
    let note_app_rect = Rect::new(x + 12.0, ry, 114.0, 22.0);
    let note_app_focused = s.focused_field == Some(SettingsTextField::NoteApp);
    if note_app_focused {
        c.draw_text_field_interactive(
            note_app_rect,
            &s.app_notes.draft_app,
            "App name",
            false,
            true,
            s.field_selected_all,
            p,
        );
    } else {
        let app_pick = if s.app_notes.draft_app.is_empty() {
            "Choose app"
        } else {
            s.app_notes.draft_app.as_str()
        };
        c.draw_picker(note_app_rect, app_pick, p);
    }
    layout.hit_regions.push(HitRegion {
        id: "privacy:note_app".into(),
        rect: note_app_rect,
    });
    let note_body_rect = Rect::new(x + 132.0, ry, w - 218.0, 22.0);
    let note_body_focused = s.focused_field == Some(SettingsTextField::NoteBody);
    c.draw_text_field_interactive(
        note_body_rect,
        &s.app_notes.draft_note,
        "One line, up to 200 chars",
        false,
        note_body_focused,
        note_body_focused && s.field_selected_all,
        p,
    );
    layout.hit_regions.push(HitRegion {
        id: "privacy:note_body".into(),
        rect: note_body_rect,
    });
    let add_btn = Rect::new(x + w - 80.0, ry, 68.0, 22.0);
    let add_label = if s.app_notes.editing.is_some() {
        "Save note"
    } else {
        "Add note"
    };
    c.draw_button(add_btn, add_label, false, !s.app_notes.can_submit(), p);
    layout.hit_regions.push(HitRegion {
        id: "privacy:add_note".into(),
        rect: add_btn,
    });
    y = card3.bottom() + 10.0;

    // 4. Diagnostics & Permissions
    y = draw_section_header(c, p, x, y, "Diagnostics & Permissions");
    let card4 = Rect::new(x, y, w, 66.0);
    draw_card_frame(c, p, card4);
    ry = y + 8.0;
    let diag_btn = Rect::new(x + 12.0, ry, 166.0, 24.0);
    c.draw_button(diag_btn, "Copy Diagnostic Report", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "privacy:copy_report".into(),
        rect: diag_btn,
    });
    if let Some(note) = &s.report_note {
        c.draw_text(
            x + 188.0,
            ry + 5.0,
            note,
            type_scale::CAPTION,
            FontWeight::Medium,
            false,
            p.landed,
        );
    }
    ry += 32.0;
    let perm_line = format!(
        "Screen capture: {}  ·  Accessibility: {}  ·  Microphone: {}",
        if s.permissions.screen_capture_ok {
            "OK"
        } else {
            "Missing"
        },
        if s.permissions.accessibility_ok {
            "OK"
        } else {
            "Missing"
        },
        s.permissions.microphone_label
    );
    c.draw_text_truncated(
        x + 12.0,
        ry,
        w - 24.0,
        &perm_line,
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    card4.bottom() + 14.0
}

fn draw_about_pane(
    c: &mut Canvas,
    s: &SettingsState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut SettingsLayout,
) -> f32 {
    // 1. Brand card
    let card1 = Rect::new(x, y, w, 102.0);
    draw_card_frame(c, p, card1);
    c.draw_drop_mark(x + 16.0, y + 14.0, 36.0, p);
    c.draw_text(
        x + 64.0,
        y + 14.0,
        "Freefall",
        type_scale::TITLE,
        FontWeight::Semibold,
        false,
        p.ink,
    );
    c.draw_text(
        x + 64.0,
        y + 36.0,
        &format!("Version {}. Open source (MIT license), model-agnostic.", s.app_version),
        type_scale::CALLOUT,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    draw_row_divider(c, p, x, y + 60.0, w);
    let links = [
        ("GitHub", "about:link_github"),
        ("Issues", "about:link_issues"),
        ("Security", "about:link_security"),
    ];
    for (i, (label, id)) in links.iter().enumerate() {
        let bx = x + 12.0 + i as f32 * 82.0;
        let rect = Rect::new(bx, y + 70.0, 74.0, 22.0);
        c.draw_button(rect, label, false, false, p);
        layout.hit_regions.push(HitRegion { id: (*id).into(), rect });
    }
    y = card1.bottom() + 14.0;

    // 2. Updates card
    y = draw_section_header(c, p, x, y, "Updates");
    let card2 = Rect::new(x, y, w, 118.0);
    draw_card_frame(c, p, card2);
    let mut ry = y + 10.0;
    let chk_btn = Rect::new(x + 12.0, ry, 146.0, 24.0);
    c.draw_button(chk_btn, "Check for Updates...", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "about:check_updates".into(),
        rect: chk_btn,
    });
    let (status_txt, status_col) = match &s.update_status {
        UpdateBannerStatus::Idle => ("Ready to check GitHub signed releases.".into(), p.ink2),
        UpdateBannerStatus::Checking => ("Checking for updates...".into(), p.ink2),
        UpdateBannerStatus::UpToDate => (format!("Up to date (v{}).", s.app_version), p.landed),
        UpdateBannerStatus::Available { version, .. } => (format!("Freefall v{version} is available."), p.canopy),
        UpdateBannerStatus::Downloading { version, progress } => (
            format!("Downloading v{version} ({}%)...", (progress * 100.0).round() as i32),
            p.sky,
        ),
        UpdateBannerStatus::Downloaded { version } => (format!("Freefall v{version} ready to install."), p.landed),
        UpdateBannerStatus::Error(err) => (err.clone(), p.cutaway),
    };
    c.draw_text_truncated(
        x + 168.0,
        ry + 6.0,
        w - 180.0,
        &status_txt,
        type_scale::CAPTION,
        FontWeight::Medium,
        false,
        status_col,
    );
    ry += 34.0;
    draw_row_divider(c, p, x, ry, w);
    ry += 9.0;
    c.draw_text(
        x + 12.0,
        ry + 2.0,
        "Check for updates once a day",
        type_scale::BODY,
        FontWeight::Regular,
        false,
        p.ink,
    );
    let sw_upd = Rect::new(x + w - 44.0, ry, 32.0, 19.0);
    c.draw_switch(sw_upd, s.update_daily, p);
    layout.hit_regions.push(HitRegion {
        id: "about:update_daily".into(),
        rect: sw_upd,
    });
    ry += 28.0;
    if matches!(s.update_status, UpdateBannerStatus::Downloaded { .. }) {
        let inst = Rect::new(x + 12.0, ry, 140.0, 22.0);
        c.draw_button(inst, "Install & Restart", true, s.task_running, p);
        layout.hit_regions.push(HitRegion {
            id: "about:install_update".into(),
            rect: inst,
        });
    } else {
        c.draw_text_truncated(
            x + 12.0,
            ry + 4.0,
            w - 24.0,
            "Checks GitHub for signed releases and only notifies you; nothing downloads silently.",
            type_scale::CAPTION,
            FontWeight::Regular,
            false,
            p.ink2,
        );
    }
    y = card2.bottom() + 14.0;

    // 3. Diagnostic report card
    y = draw_section_header(c, p, x, y, "Something not working?");
    let card3 = Rect::new(x, y, w, 92.0);
    draw_card_frame(c, p, card3);
    ry = y + 10.0;
    let rpt_btn = Rect::new(x + 12.0, ry, 120.0, 24.0);
    c.draw_button(rpt_btn, "Copy a report", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "about:copy_report".into(),
        rect: rpt_btn,
    });
    if let Some(note) = &s.report_note {
        c.draw_text(
            x + 142.0,
            ry + 6.0,
            note,
            type_scale::CAPTION,
            FontWeight::Medium,
            false,
            p.landed,
        );
    }
    c.draw_text_wrapped(
        x + 12.0,
        ry + 32.0,
        w - 24.0,
        15.0,
        3,
        "Copies app and Windows versions, mode, model, permission status and redacted brain error lines. No keys, request text or screen content.",
        type_scale::CAPTION,
        FontWeight::Regular,
        false,
        p.ink2,
    );

    card3.bottom() + 14.0
}

fn draw_remove_notes_dialog(c: &mut Canvas, app: &str, p: &Palette, w: f32, h: f32, layout: &mut SettingsLayout) {
    c.fill_rect(0.0, 0.0, w, h, Rgba::BLACK.with_alpha(0.36));
    let dlg = Rect::new((w - 340.0) * 0.5, (h - 136.0) * 0.5, 340.0, 136.0);
    c.fill_rounded_rect(
        Rect::new(dlg.x, dlg.y + 4.0, dlg.w, dlg.h),
        radius::WINDOW,
        Rgba::BLACK.with_alpha(0.18),
    );
    c.fill_rounded_rect(dlg, radius::WINDOW, p.surface);
    c.stroke_rounded_rect(dlg, radius::WINDOW, 1.0, p.hairline_strong);
    c.draw_text_truncated(
        dlg.x + 18.0,
        dlg.y + 18.0,
        dlg.w - 36.0,
        &format!("Remove all notes for {app}?"),
        type_scale::HEADLINE,
        FontWeight::Semibold,
        false,
        p.ink,
    );
    c.draw_text_wrapped(
        dlg.x + 18.0,
        dlg.y + 44.0,
        dlg.w - 36.0,
        15.0,
        2,
        "Every note for this app is deleted. This cannot be undone.",
        type_scale::CALLOUT,
        FontWeight::Regular,
        false,
        p.ink2,
    );
    let cancel_btn = Rect::new(dlg.x + dlg.w - 210.0, dlg.y + dlg.h - 38.0, 74.0, 26.0);
    c.draw_button(cancel_btn, "Cancel", false, false, p);
    layout.hit_regions.push(HitRegion {
        id: "privacy:cancel_remove_notes".into(),
        rect: cancel_btn,
    });
    let confirm_btn = Rect::new(dlg.x + dlg.w - 128.0, dlg.y + dlg.h - 38.0, 110.0, 26.0);
    c.fill_rounded_rect(confirm_btn, radius::BUTTON, p.cutaway);
    let tw = measure_text("Remove all notes", type_scale::CAPTION, FontWeight::Semibold, false);
    c.draw_text(
        confirm_btn.x + (confirm_btn.w - tw) * 0.5,
        confirm_btn.y + 7.0,
        "Remove all notes",
        type_scale::CAPTION,
        FontWeight::Semibold,
        false,
        Rgba::WHITE,
    );
    layout.hit_regions.push(HitRegion {
        id: "privacy:confirm_remove_notes".into(),
        rect: confirm_btn,
    });
}

// ---------------------------------------------------------------------------
// Shared Pure-Rust RGBA Surface, SDF Canvas, Crisp Vector Font & PNG Encoder
// (Reused by `history.rs` via `super::settings` so `src/ui/mod.rs` stays 2 lines!)
// ---------------------------------------------------------------------------

/// Axis-aligned floating-point rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> f32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }
}

/// Owned 8-bit straight-alpha RGBA framebuffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel(&self, x: u32, y: u32) -> Rgba {
        let i = ((y * self.width + x) * 4) as usize;
        Rgba {
            r: self.pixels[i],
            g: self.pixels[i + 1],
            b: self.pixels[i + 2],
            a: self.pixels[i + 3],
        }
    }

    /// Encodes this framebuffer into a spec-compliant standard 8-bit RGBA PNG.
    pub fn to_png(&self) -> Vec<u8> {
        encode_png(self.width, self.height, &self.pixels)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FontWeight {
    Regular,
    Medium,
    Semibold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlyphBadgeStatus {
    Done,
    Active,
    Waiting,
    Todo,
    Failed,
}

/// Pure-Rust anti-aliased 2D drawing canvas (logical DIPs rasterized at `scale`).
pub(crate) struct Canvas {
    width: u32,
    height: u32,
    scale: f32,
    pixels: Vec<u8>,
    clip: Option<Rect>,
}

impl Canvas {
    #[allow(dead_code)]
    pub fn new(width: u32, height: u32, bg: Rgba) -> Self {
        Self::new_scaled(width, height, 1.0, bg)
    }

    pub fn new_scaled(logical_width: u32, logical_height: u32, scale: f32, bg: Rgba) -> Self {
        let scale = if scale.is_finite() { scale.clamp(1.0, 4.0) } else { 1.0 };
        let width = ((logical_width as f32) * scale).round().max(1.0) as u32;
        let height = ((logical_height as f32) * scale).round().max(1.0) as u32;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let fill = [bg.r, bg.g, bg.b, bg.a];
        for px in pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&fill);
        }
        Self {
            width,
            height,
            scale,
            pixels,
            clip: None,
        }
    }

    pub fn into_image(self) -> RgbaImage {
        RgbaImage {
            width: self.width,
            height: self.height,
            pixels: self.pixels,
        }
    }

    pub fn set_clip(&mut self, clip: Option<Rect>) {
        let s = self.scale;
        self.clip = clip.map(|r| Rect::new(r.x * s, r.y * s, r.w * s, r.h * s));
    }

    #[inline]
    fn clip_bounds(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> (i32, i32, i32, i32) {
        let mut min_x = x0.max(0);
        let mut min_y = y0.max(0);
        let mut max_x = x1.min(self.width as i32);
        let mut max_y = y1.min(self.height as i32);
        if let Some(cl) = self.clip {
            min_x = min_x.max((cl.x - 0.5).ceil() as i32);
            min_y = min_y.max((cl.y - 0.5).ceil() as i32);
            max_x = max_x.min((cl.right() - 0.5).floor() as i32 + 1);
            max_y = max_y.min((cl.bottom() - 0.5).floor() as i32 + 1);
        }
        (min_x, min_y, max_x, max_y)
    }

    #[inline]
    fn blend_px_unclipped(&mut self, x: i32, y: i32, color: Rgba, coverage: f32) {
        let idx = ((y as u32 * self.width + x as u32) * 4) as usize;
        if color.a == 255 && coverage >= 0.999 {
            self.pixels[idx] = color.r;
            self.pixels[idx + 1] = color.g;
            self.pixels[idx + 2] = color.b;
            self.pixels[idx + 3] = 255;
            return;
        }
        let a = (color.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
        if a <= 0.001 {
            return;
        }
        let inv = 1.0 - a;
        let dr = self.pixels[idx] as f32;
        let dg = self.pixels[idx + 1] as f32;
        let db = self.pixels[idx + 2] as f32;
        self.pixels[idx] = (color.r as f32 * a + dr * inv + 0.5).clamp(0.0, 255.0) as u8;
        self.pixels[idx + 1] = (color.g as f32 * a + dg * inv + 0.5).clamp(0.0, 255.0) as u8;
        self.pixels[idx + 2] = (color.b as f32 * a + db * inv + 0.5).clamp(0.0, 255.0) as u8;
        self.pixels[idx + 3] = 255;
    }

    #[inline]
    fn fill_span_unclipped(&mut self, y: i32, x0: i32, x1: i32, color: Rgba) {
        if x0 >= x1 || color.a == 0 {
            return;
        }
        let row_start = ((y as u32 * self.width + x0 as u32) * 4) as usize;
        let row_end = ((y as u32 * self.width + x1 as u32) * 4) as usize;
        let slice = &mut self.pixels[row_start..row_end];
        if color.a == 255 {
            let fill = [color.r, color.g, color.b, 255];
            for px in slice.chunks_exact_mut(4) {
                px.copy_from_slice(&fill);
            }
            return;
        }
        let a = color.a as f32 / 255.0;
        let inv = 1.0 - a;
        let sr = color.r as f32 * a + 0.5;
        let sg = color.g as f32 * a + 0.5;
        let sb = color.b as f32 * a + 0.5;
        for px in slice.chunks_exact_mut(4) {
            px[0] = (sr + px[0] as f32 * inv).clamp(0.0, 255.0) as u8;
            px[1] = (sg + px[1] as f32 * inv).clamp(0.0, 255.0) as u8;
            px[2] = (sb + px[2] as f32 * inv).clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if w <= 0.0 || h <= 0.0 || color.a == 0 {
            return;
        }
        let s = self.scale;
        let x = x * s;
        let y = y * s;
        let w = w * s;
        let h = h * s;
        let (x0, y0, x1, y1) = self.clip_bounds(
            x.floor() as i32,
            y.floor() as i32,
            (x + w).ceil() as i32,
            (y + h).ceil() as i32,
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let ix0 = (x.ceil() as i32).clamp(x0, x1);
        let ix1 = ((x + w).floor() as i32).clamp(ix0, x1);
        for py in y0..y1 {
            let cy = (py as f32 + 1.0).min(y + h) - (py as f32).max(y);
            if cy <= 0.0 {
                continue;
            }
            if cy >= 0.999 && ix0 < ix1 {
                for px in x0..ix0 {
                    let cx = (px as f32 + 1.0).min(x + w) - (px as f32).max(x);
                    if cx > 0.0 {
                        self.blend_px_unclipped(px, py, color, cx);
                    }
                }
                self.fill_span_unclipped(py, ix0, ix1, color);
                for px in ix1..x1 {
                    let cx = (px as f32 + 1.0).min(x + w) - (px as f32).max(x);
                    if cx > 0.0 {
                        self.blend_px_unclipped(px, py, color, cx);
                    }
                }
            } else {
                for px in x0..x1 {
                    let cx = (px as f32 + 1.0).min(x + w) - (px as f32).max(x);
                    if cx > 0.0 {
                        self.blend_px_unclipped(px, py, color, cx * cy);
                    }
                }
            }
        }
    }

    pub fn fill_rounded_rect(&mut self, r: Rect, rad: f32, color: Rgba) {
        if r.w <= 0.0 || r.h <= 0.0 || color.a == 0 {
            return;
        }
        let s = self.scale;
        let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let rad = (rad * s).min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let hx = r.w * 0.5 - rad;
        let hy = r.h * 0.5 - rad;
        let (x0, y0, x1, y1) = self.clip_bounds(
            (r.x - 1.0).floor() as i32,
            (r.y - 1.0).floor() as i32,
            (r.right() + 1.0).ceil() as i32,
            (r.bottom() + 1.0).ceil() as i32,
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let limit = rad - 0.5;
        let solid_x0 = (r.x.ceil() as i32).clamp(x0, x1);
        let solid_x1 = ((r.right() - 1.0).floor() as i32 + 1).clamp(solid_x0, x1);
        let flat_x0 = ((r.x + rad - 0.5).ceil() as i32).clamp(x0, x1);
        let flat_x1 = (((r.right() - rad - 0.5).floor() as i32) + 1).clamp(flat_x0, x1);
        for py in y0..y1 {
            let dy = ((py as f32 + 0.5) - cy).abs() - hy;
            if dy <= 0.0 && dy <= limit {
                for px in x0..solid_x0 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let d = dx.max(0.0) + dx.max(dy).min(0.0) - rad;
                    if d < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                    }
                }
                self.fill_span_unclipped(py, solid_x0, solid_x1, color);
                for px in solid_x1..x1 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let d = dx.max(0.0) + dx.max(dy).min(0.0) - rad;
                    if d < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                    }
                }
            } else if dy > 0.0 {
                let dy2 = dy * dy;
                for px in x0..flat_x0 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let d = if dx > 0.0 {
                        (dx * dx + dy2).sqrt() - rad
                    } else {
                        dy - rad
                    };
                    if d < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                    }
                }
                let flat_d = dy - rad;
                if flat_d <= -0.5 {
                    self.fill_span_unclipped(py, flat_x0, flat_x1, color);
                } else if flat_d < 0.5 {
                    let cov = (0.5 - flat_d).clamp(0.0, 1.0);
                    for px in flat_x0..flat_x1 {
                        self.blend_px_unclipped(px, py, color, cov);
                    }
                }
                for px in flat_x1..x1 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let d = if dx > 0.0 {
                        (dx * dx + dy2).sqrt() - rad
                    } else {
                        dy - rad
                    };
                    if d < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                    }
                }
            } else {
                for px in x0..x1 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let d = dx.max(0.0) + dx.max(dy).min(0.0) - rad;
                    if d < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                    }
                }
            }
        }
    }

    pub fn stroke_rounded_rect(&mut self, r: Rect, rad: f32, stroke_w: f32, color: Rgba) {
        if r.w <= 0.0 || r.h <= 0.0 || color.a == 0 {
            return;
        }
        let s = self.scale;
        let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let rad = (rad * s).min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        let half = stroke_w * s * 0.5;
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let hx = r.w * 0.5 - rad;
        let hy = r.h * 0.5 - rad;
        let pad = half + 1.5;
        let (x0, y0, x1, y1) = self.clip_bounds(
            (r.x - pad).floor() as i32,
            (r.y - pad).floor() as i32,
            (r.right() + pad).ceil() as i32,
            (r.bottom() + pad).ceil() as i32,
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let inner_limit = rad - half - 0.5;
        let skip_x0 = ((r.x + half).ceil() as i32).clamp(x0, x1);
        let skip_x1 = (((r.right() - half - 1.0).floor() as i32) + 1).clamp(skip_x0, x1);
        for py in y0..y1 {
            let dy = ((py as f32 + 0.5) - cy).abs() - hy;
            if dy <= 0.0 && dy <= inner_limit {
                for px in x0..skip_x0 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let d = dx.max(0.0) + dx.max(dy).min(0.0) - rad;
                    let edge = d.abs() - half;
                    if edge < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - edge).clamp(0.0, 1.0));
                    }
                }
                for px in skip_x1..x1 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let d = dx.max(0.0) + dx.max(dy).min(0.0) - rad;
                    let edge = d.abs() - half;
                    if edge < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - edge).clamp(0.0, 1.0));
                    }
                }
            } else {
                let dy_pos = dy.max(0.0);
                let dy2 = dy_pos * dy_pos;
                for px in x0..x1 {
                    let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                    let dx_pos = dx.max(0.0);
                    let d = (dx_pos * dx_pos + dy2).sqrt() + dx.max(dy).min(0.0) - rad;
                    let edge = d.abs() - half;
                    if edge < 0.5 {
                        self.blend_px_unclipped(px, py, color, (0.5 - edge).clamp(0.0, 1.0));
                    }
                }
            }
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, rad: f32, color: Rgba) {
        let s = self.scale;
        let cx = cx * s;
        let cy = cy * s;
        let rad = rad * s;
        let (x0, y0, x1, y1) = self.clip_bounds(
            (cx - rad - 1.0).floor() as i32,
            (cy - rad - 1.0).floor() as i32,
            (cx + rad + 1.0).ceil() as i32,
            (cy + rad + 1.0).ceil() as i32,
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for py in y0..y1 {
            let dy = (py as f32 + 0.5) - cy;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5) - cx;
                let d = fast_hypot(dx, dy) - rad;
                if d < 0.5 {
                    self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                }
            }
        }
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, rad: f32, stroke_w: f32, color: Rgba) {
        let s = self.scale;
        let cx = cx * s;
        let cy = cy * s;
        let rad = rad * s;
        let half = stroke_w * s * 0.5;
        let pad = rad + half + 1.5;
        let (x0, y0, x1, y1) = self.clip_bounds(
            (cx - pad).floor() as i32,
            (cy - pad).floor() as i32,
            (cx + pad).ceil() as i32,
            (cy + pad).ceil() as i32,
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for py in y0..y1 {
            let dy = (py as f32 + 0.5) - cy;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5) - cx;
                let d = (fast_hypot(dx, dy) - rad).abs() - half;
                if d < 0.5 {
                    self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                }
            }
        }
    }

    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, stroke_w: f32, color: Rgba) {
        let s = self.scale;
        let x0 = x0 * s;
        let y0 = y0 * s;
        let x1 = x1 * s;
        let y1 = y1 * s;
        let half = stroke_w * s * 0.5;
        let pad = half + 1.5;
        let (min_x, min_y, max_x, max_y) = self.clip_bounds(
            (x0.min(x1) - pad).floor() as i32,
            (y0.min(y1) - pad).floor() as i32,
            (x0.max(x1) + pad).ceil() as i32,
            (y0.max(y1) + pad).ceil() as i32,
        );
        if min_x >= max_x || min_y >= max_y {
            return;
        }
        for py in min_y..max_y {
            for px in min_x..max_x {
                let d = dist_to_segment(px as f32 + 0.5, py as f32 + 0.5, x0, y0, x1, y1) - half;
                if d < 0.5 {
                    self.blend_px_unclipped(px, py, color, (0.5 - d).clamp(0.0, 1.0));
                }
            }
        }
    }

    /// Amber diagonal confirmation-wait hatch (`HistoryView.swift:189-203`), clipped to rounded rect!
    pub fn draw_hatch_rounded(&mut self, r: Rect, rad: f32, p: &Palette) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let s = self.scale;
        let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let rad = (rad * s).min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let hx = r.w * 0.5 - rad;
        let hy = r.h * 0.5 - rad;
        let bg = p.hold.with_alpha(0.25);
        let stripe = p.hold;
        let pitch = 5.0 * s;
        let half_stripe = 0.75 * s;
        let (x0, y0, x1, y1) = self.clip_bounds(
            (r.x - 1.0).floor() as i32,
            (r.y - 1.0).floor() as i32,
            (r.right() + 1.0).ceil() as i32,
            (r.bottom() + 1.0).ceil() as i32,
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            let dy = (fy - cy).abs() - hy;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let dx = (fx - cx).abs() - hx;
                let d = fast_hypot(dx.max(0.0), dy.max(0.0)) + dx.max(dy).min(0.0) - rad;
                let mask = (0.5 - d).clamp(0.0, 1.0);
                if mask <= 0.0 {
                    continue;
                }
                self.blend_px_unclipped(px, py, bg, mask);
                // Crisp 45-degree amber stripes spaced every 5 logical px
                let u = ((fx - r.x) + (fy - r.y)).rem_euclid(pitch);
                let sd = u.min(pitch - u);
                let perp = sd * std::f32::consts::FRAC_1_SQRT_2;
                let line_cov = (half_stripe - perp + 0.35).clamp(0.0, 1.0);
                if line_cov > 0.0 {
                    self.blend_px_unclipped(px, py, stripe, mask * line_cov);
                }
            }
        }
    }

    /// Exact Canopy DropMark teardrop (§2.4: tip `(3,3)`, circle center `(16,16)` r=`9` in 28×28 box).
    pub fn draw_drop_mark(&mut self, x: f32, y: f32, size: f32, p: &Palette) {
        let ds = self.scale;
        let logical_scale = size / 28.0;
        let px_x = x * ds;
        let px_y = y * ds;
        let px_size = size * ds;
        let px_scale = px_size / 28.0;
        let (x0, y0, x1, y1) = self.clip_bounds(
            (px_x - 1.0).floor() as i32,
            (px_y - 1.0).floor() as i32,
            (px_x + px_size + 1.0).ceil() as i32,
            (px_y + px_size + 1.0).ceil() as i32,
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for py in y0..y1 {
            let ly = (py as f32 + 0.5 - px_y) / px_scale;
            for px in x0..x1 {
                let lx = (px as f32 + 0.5 - px_x) / px_scale;
                let d_circle = fast_hypot(lx - 16.0, ly - 16.0) - 9.0;
                let d_tri = sd_triangle(lx, ly, (3.0, 3.0), (18.43, 7.34), (7.34, 18.43));
                let d = d_circle.min(d_tri) * px_scale;
                if d < 0.6 {
                    let t = ((lx + ly) / 56.0).clamp(0.0, 1.0);
                    let col = if t < 0.5 {
                        p.canopy_hi.lerp(p.canopy, t * 2.0)
                    } else {
                        p.canopy.lerp(p.canopy_deep, (t - 0.5) * 2.0)
                    };
                    self.blend_px_unclipped(px, py, col, (0.5 - d).clamp(0.0, 1.0));
                }
                let border = (d + 0.5 * ds).abs() - 0.55 * ds;
                if border < 0.5 {
                    self.blend_px_unclipped(px, py, Rgba::WHITE.with_alpha(0.9), (0.5 - border).clamp(0.0, 1.0));
                }
            }
        }
        // Subtle specular highlight (logical coords: fill_circle applies self.scale)
        self.fill_circle(
            x + 12.5 * logical_scale,
            y + 12.5 * logical_scale,
            2.8 * logical_scale,
            Rgba::WHITE.with_alpha(0.32),
        );
    }

    /// 16×16 status glyph (`Components.swift:StepGlyph`).
    pub fn draw_step_glyph(&mut self, cx: f32, cy: f32, status: GlyphBadgeStatus, p: &Palette) {
        match status {
            GlyphBadgeStatus::Done => {
                self.fill_circle(cx, cy, 8.0, p.canopy_soft);
                self.draw_line(cx - 3.2, cy + 0.2, cx - 0.8, cy + 2.8, 1.6, p.canopy);
                self.draw_line(cx - 0.8, cy + 2.8, cx + 3.5, cy - 2.6, 1.6, p.canopy);
            }
            GlyphBadgeStatus::Active => {
                self.fill_circle(cx, cy, 8.0, p.canopy_soft);
                self.fill_circle(cx, cy, 3.0, p.canopy);
            }
            GlyphBadgeStatus::Waiting => {
                self.stroke_circle(cx, cy, 6.0, 2.0, p.hold);
            }
            GlyphBadgeStatus::Todo => {
                self.stroke_circle(cx, cy, 6.2, 1.1, p.ink3);
            }
            GlyphBadgeStatus::Failed => {
                self.fill_circle(cx, cy, 8.0, p.cutaway.with_alpha(0.14));
                self.draw_line(cx - 2.6, cy - 2.6, cx + 2.6, cy + 2.6, 1.6, p.cutaway);
                self.draw_line(cx + 2.6, cy - 2.6, cx - 2.6, cy + 2.6, 1.6, p.cutaway);
            }
        }
    }

    pub fn draw_sidebar_icon(&mut self, pane: SettingsPane, x: f32, y: f32, s: f32, col: Rgba) {
        let cx = x + s * 0.5;
        let cy = y + s * 0.5;
        match pane {
            SettingsPane::General => {
                self.stroke_circle(cx, cy, 3.3, 1.5, col);
                for k in 0..6 {
                    let a = (k as f32) * std::f32::consts::PI / 3.0;
                    self.draw_line(
                        cx + a.cos() * 4.2,
                        cy + a.sin() * 4.2,
                        cx + a.cos() * 5.8,
                        cy + a.sin() * 5.8,
                        1.4,
                        col,
                    );
                }
            }
            SettingsPane::Voice => {
                self.fill_rounded_rect(Rect::new(cx - 2.3, cy - 5.2, 4.6, 7.0), 2.3, col);
                self.draw_line(cx - 4.0, cy + 0.5, cx - 4.0, cy + 2.2, 1.3, col);
                self.draw_line(cx + 4.0, cy + 0.5, cx + 4.0, cy + 2.2, 1.3, col);
                self.draw_line(cx - 4.0, cy + 2.2, cx + 4.0, cy + 2.2, 1.3, col);
                self.draw_line(cx, cy + 2.4, cx, cy + 5.2, 1.3, col);
                self.draw_line(cx - 2.5, cy + 5.2, cx + 2.5, cy + 5.2, 1.3, col);
            }
            SettingsPane::Models => {
                self.stroke_rounded_rect(Rect::new(cx - 3.8, cy - 3.8, 7.6, 7.6), 1.5, 1.3, col);
                self.fill_rounded_rect(Rect::new(cx - 1.6, cy - 1.6, 3.2, 3.2), 0.7, col);
                for off in [-2.0_f32, 2.0] {
                    self.draw_line(cx + off, cy - 5.8, cx + off, cy - 4.2, 1.1, col);
                    self.draw_line(cx + off, cy + 4.2, cx + off, cy + 5.8, 1.1, col);
                    self.draw_line(cx - 5.8, cy + off, cx - 4.2, cy + off, 1.1, col);
                    self.draw_line(cx + 4.2, cy + off, cx + 5.8, cy + off, 1.1, col);
                }
            }
            SettingsPane::Safety => {
                self.draw_line(cx, cy - 5.2, cx + 4.4, cy - 3.2, 1.4, col);
                self.draw_line(cx + 4.4, cy - 3.2, cx + 3.8, cy + 1.8, 1.4, col);
                self.draw_line(cx + 3.8, cy + 1.8, cx, cy + 5.4, 1.4, col);
                self.draw_line(cx, cy + 5.4, cx - 3.8, cy + 1.8, 1.4, col);
                self.draw_line(cx - 3.8, cy + 1.8, cx - 4.4, cy - 3.2, 1.4, col);
                self.draw_line(cx - 4.4, cy - 3.2, cx, cy - 5.2, 1.4, col);
            }
            SettingsPane::Shortcuts => {
                self.stroke_rounded_rect(Rect::new(cx - 5.2, cy - 3.6, 10.4, 7.2), 1.6, 1.3, col);
                self.draw_line(cx - 3.0, cy - 1.0, cx + 3.0, cy - 1.0, 1.1, col);
                self.draw_line(cx - 2.2, cy + 1.4, cx + 2.2, cy + 1.4, 1.1, col);
            }
            SettingsPane::Privacy => {
                self.fill_rounded_rect(Rect::new(cx - 4.2, cy - 0.8, 8.4, 6.0), 1.6, col);
                self.stroke_circle(cx, cy - 2.0, 2.5, 1.3, col);
            }
            SettingsPane::About => {
                self.fill_circle(cx, cy - 3.5, 1.1, col);
                self.draw_line(cx, cy - 0.8, cx, cy + 4.4, 1.6, col);
            }
        }
    }

    pub fn draw_switch(&mut self, r: Rect, on: bool, p: &Palette) {
        let track = if on { p.canopy } else { p.ink.with_alpha(0.14) };
        self.fill_rounded_rect(r, r.h * 0.5, track);
        let thumb_r = (r.h - 3.0) * 0.5;
        let thumb_cx = if on {
            r.right() - thumb_r - 1.5
        } else {
            r.x + thumb_r + 1.5
        };
        let thumb_cy = r.y + r.h * 0.5;
        self.fill_circle(thumb_cx, thumb_cy + 0.6, thumb_r, Rgba::BLACK.with_alpha(0.16));
        self.fill_circle(thumb_cx, thumb_cy, thumb_r, Rgba::WHITE);
    }

    pub fn draw_slider(&mut self, r: Rect, value: f32, p: &Palette) {
        let v = value.clamp(0.0, 1.0);
        let cy = r.y + r.h * 0.5;
        let track = Rect::new(r.x, cy - 2.0, r.w, 4.0);
        self.fill_rounded_rect(track, 2.0, p.ink.with_alpha(0.14));
        if v > 0.01 {
            self.fill_rounded_rect(Rect::new(r.x, cy - 2.0, r.w * v, 4.0), 2.0, p.canopy);
        }
        let kx = r.x + v * r.w;
        self.fill_circle(kx, cy + 0.8, 6.2, Rgba::BLACK.with_alpha(0.14));
        self.fill_circle(kx, cy, 6.0, Rgba::WHITE);
        self.stroke_circle(kx, cy, 6.0, 0.9, p.hairline_strong);
    }

    pub fn draw_progress_bar(&mut self, r: Rect, value: f32, p: &Palette) {
        let v = value.clamp(0.0, 1.0);
        self.fill_rounded_rect(r, r.h * 0.5, p.surface_sunken);
        self.stroke_rounded_rect(r, r.h * 0.5, 0.7, p.hairline);
        if v > 0.01 {
            self.fill_rounded_rect(Rect::new(r.x, r.y, (r.w * v).max(r.h), r.h), r.h * 0.5, p.canopy);
        }
    }

    pub fn draw_level_bar(&mut self, r: Rect, level: f32, p: &Palette) {
        let lv = level.clamp(0.0, 1.0);
        self.fill_rounded_rect(r, r.h * 0.5, p.surface_sunken);
        self.stroke_rounded_rect(r, r.h * 0.5, 0.7, p.hairline);
        let fill_w = r.w * lv;
        if fill_w > 1.0 {
            let col = if lv > 0.85 {
                p.cutaway
            } else if lv > 0.65 {
                p.hold
            } else {
                p.landed
            };
            self.fill_rounded_rect(Rect::new(r.x, r.y, fill_w.min(r.w), r.h), r.h * 0.5, col);
        }
    }

    pub fn draw_mode_segments(
        &mut self,
        r: Rect,
        selected: InputMode,
        drive_allowed: bool,
        p: &Palette,
        layout: &mut SettingsLayout,
    ) {
        self.fill_rounded_rect(r, 9.0, p.surface_sunken);
        let inner_w = (r.w - 4.0) / 4.0;
        for (i, m) in InputMode::ALL.iter().copied().enumerate() {
            let seg = Rect::new(r.x + 2.0 + i as f32 * inner_w, r.y + 2.0, inner_w - 1.0, r.h - 4.0);
            let disabled = m == InputMode::Drive && !drive_allowed;
            layout.hit_regions.push(HitRegion {
                id: format!("general:mode:{}", m.wire_name()),
                rect: seg,
            });
            if m == selected {
                self.fill_rounded_rect(
                    Rect::new(seg.x, seg.y + 0.8, seg.w, seg.h),
                    radius::SEGMENT,
                    Rgba::BLACK.with_alpha(0.08),
                );
                self.fill_rounded_rect(seg, radius::SEGMENT, p.surface);
            }
            let weight = if m == selected {
                FontWeight::Semibold
            } else {
                FontWeight::Regular
            };
            let tw = measure_text(m.title(), type_scale::CALLOUT, weight, false);
            self.draw_text(
                seg.x + (seg.w - tw) * 0.5,
                seg.y + 5.0,
                m.title(),
                type_scale::CALLOUT,
                weight,
                false,
                if disabled { p.ink3 } else { p.ink },
            );
        }
    }

    pub fn draw_segmented_control(
        &mut self,
        r: Rect,
        options: &[(&str, bool)],
        p: &Palette,
        id_prefix: &str,
        layout: &mut SettingsLayout,
    ) {
        self.fill_rounded_rect(r, 8.0, p.surface_sunken);
        let n = options.len().max(1) as f32;
        let inner_w = (r.w - 4.0) / n;
        for (i, (label, is_sel)) in options.iter().enumerate() {
            let seg = Rect::new(r.x + 2.0 + i as f32 * inner_w, r.y + 2.0, inner_w - 1.0, r.h - 4.0);
            layout.hit_regions.push(HitRegion {
                id: format!("{id_prefix}:{label}"),
                rect: seg,
            });
            if *is_sel {
                self.fill_rounded_rect(seg, radius::SEGMENT - 1.0, p.surface);
            }
            let weight = if *is_sel {
                FontWeight::Semibold
            } else {
                FontWeight::Regular
            };
            let tw = measure_text(label, type_scale::CAPTION, weight, false);
            self.draw_text(
                seg.x + (seg.w - tw) * 0.5,
                seg.y + 4.5,
                label,
                type_scale::CAPTION,
                weight,
                false,
                if *is_sel { p.ink } else { p.ink2 },
            );
        }
    }

    pub fn draw_keycap(&mut self, x: f32, y: f32, text: &str, lit: bool, p: &Palette) {
        let tw = measure_text(text, type_scale::MONO, FontWeight::Regular, true);
        let rect = Rect::new(x, y, (tw + 14.0).max(40.0), 20.0);
        self.fill_rounded_rect(rect, 5.0, p.surface);
        self.stroke_rounded_rect(
            rect,
            5.0,
            if lit { 1.5 } else { 0.8 },
            if lit { p.canopy } else { p.hairline_strong },
        );
        self.draw_text(
            rect.x + (rect.w - tw) * 0.5,
            rect.y + 4.5,
            text,
            type_scale::MONO,
            FontWeight::Regular,
            true,
            if lit { p.canopy } else { p.ink2 },
        );
    }

    pub fn draw_button(&mut self, r: Rect, label: &str, primary: bool, disabled: bool, p: &Palette) {
        let alpha = if disabled { 0.48 } else { 1.0 };
        if primary {
            self.fill_rounded_rect(r, radius::BUTTON, p.canopy.with_alpha(alpha));
        } else {
            self.fill_rounded_rect(r, radius::BUTTON, p.surface.with_alpha(alpha));
            self.stroke_rounded_rect(r, radius::BUTTON, 0.85, p.hairline_strong.with_alpha(alpha));
        }
        let weight = if primary {
            FontWeight::Semibold
        } else {
            FontWeight::Medium
        };
        let fg = if primary {
            Rgba::WHITE.with_alpha(alpha)
        } else if disabled {
            p.ink3
        } else {
            p.ink
        };
        let tw = measure_text(label, type_scale::CAPTION, weight, false);
        self.draw_text_truncated(
            r.x + ((r.w - tw) * 0.5).max(5.0),
            r.y + (r.h - type_scale::CAPTION) * 0.5,
            r.w - 10.0,
            label,
            type_scale::CAPTION,
            weight,
            false,
            fg,
        );
    }

    pub fn draw_text_field(&mut self, r: Rect, text: &str, placeholder: &str, mono: bool, p: &Palette) {
        self.draw_text_field_interactive(r, text, placeholder, mono, false, false, p);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_field_interactive(
        &mut self,
        r: Rect,
        text: &str,
        placeholder: &str,
        mono: bool,
        focused: bool,
        selected_all: bool,
        p: &Palette,
    ) {
        self.fill_rounded_rect(r, radius::FIELD - 2.0, p.surface_sunken);
        self.stroke_rounded_rect(
            r,
            radius::FIELD - 2.0,
            if focused { 1.6 } else { 0.8 },
            if focused { p.canopy } else { p.hairline_strong },
        );
        let sz = if mono { type_scale::MONO } else { type_scale::CAPTION };
        if selected_all && !text.is_empty() {
            let sel_w = measure_text(text, sz, FontWeight::Regular, mono)
                .min(r.w - 14.0)
                .max(4.0);
            self.fill_rounded_rect(
                Rect::new(r.x + 5.0, r.y + 3.0, sel_w + 4.0, r.h - 6.0),
                2.5,
                p.canopy.with_alpha(0.22),
            );
        }
        let (shown, col) = if text.is_empty() {
            (placeholder, p.ink3)
        } else {
            (text, p.ink)
        };
        self.draw_text_truncated(
            r.x + 7.0,
            r.y + (r.h - sz) * 0.5,
            r.w - 14.0,
            shown,
            sz,
            FontWeight::Regular,
            mono,
            col,
        );
        if focused && !selected_all {
            let tw = if text.is_empty() {
                0.0
            } else {
                measure_text(text, sz, FontWeight::Regular, mono)
            };
            let cx = (r.x + 8.0 + tw).min(r.right() - 5.0);
            self.fill_rect(cx, r.y + 4.0, 1.4, r.h - 8.0, p.canopy);
        }
    }

    pub fn draw_picker(&mut self, r: Rect, selected: &str, p: &Palette) {
        self.fill_rounded_rect(r, radius::FIELD - 2.0, p.surface);
        self.stroke_rounded_rect(r, radius::FIELD - 2.0, 0.85, p.hairline_strong);
        self.draw_text_truncated(
            r.x + 8.0,
            r.y + (r.h - type_scale::CAPTION) * 0.5,
            r.w - 24.0,
            selected,
            type_scale::CAPTION,
            FontWeight::Medium,
            false,
            p.ink,
        );
        // Subtle down chevron
        let cx = r.right() - 10.0;
        let cy = r.y + r.h * 0.5;
        self.draw_line(cx - 3.0, cy - 1.5, cx, cy + 1.8, 1.2, p.ink3);
        self.draw_line(cx, cy + 1.8, cx + 3.0, cy - 1.5, 1.2, p.ink3);
    }

    pub fn draw_stepper(&mut self, r: Rect, p: &Palette, layout: &mut SettingsLayout) {
        self.fill_rounded_rect(r, radius::BUTTON, p.surface);
        self.stroke_rounded_rect(r, radius::BUTTON, 0.85, p.hairline_strong);
        let mid = r.x + r.w * 0.5;
        self.fill_rect(mid, r.y + 3.0, 1.0, r.h - 6.0, p.hairline);
        let cy = r.y + r.h * 0.5;
        // Minus
        let lx = r.x + r.w * 0.25;
        self.draw_line(lx - 3.5, cy, lx + 3.5, cy, 1.4, p.ink);
        // Plus
        let rx = r.x + r.w * 0.75;
        self.draw_line(rx - 3.5, cy, rx + 3.5, cy, 1.4, p.ink);
        self.draw_line(rx, cy - 3.5, rx, cy + 3.5, 1.4, p.ink);
        layout.hit_regions.push(HitRegion {
            id: "safety:countdown_dec".into(),
            rect: Rect::new(r.x, r.y, r.w * 0.5, r.h),
        });
        layout.hit_regions.push(HitRegion {
            id: "safety:countdown_inc".into(),
            rect: Rect::new(mid, r.y, r.w * 0.5, r.h),
        });
    }

    // --- Analytical SDF Vector Typography ---

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: FontWeight, mono: bool, color: Rgba) {
        let mut pen = x;
        for ch in text.chars() {
            let adv = glyph_advance(ch, size, mono);
            if ch != ' ' {
                self.draw_glyph(pen, y, ch, size, weight, mono, color);
            }
            pen += adv;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_truncated(
        &mut self,
        x: f32,
        y: f32,
        max_w: f32,
        text: &str,
        size: f32,
        weight: FontWeight,
        mono: bool,
        color: Rgba,
    ) {
        if measure_text(text, size, weight, mono) <= max_w {
            self.draw_text(x, y, text, size, weight, mono, color);
            return;
        }
        let ell_w = measure_text("...", size, weight, mono);
        let budget = (max_w - ell_w).max(0.0);
        let mut cut = String::new();
        let mut w = 0.0;
        for ch in text.chars() {
            let a = glyph_advance(ch, size, mono);
            if w + a > budget {
                break;
            }
            cut.push(ch);
            w += a;
        }
        cut.push_str("...");
        self.draw_text(x, y, &cut, size, weight, mono, color);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_wrapped(
        &mut self,
        x: f32,
        y: f32,
        max_w: f32,
        line_h: f32,
        max_lines: usize,
        text: &str,
        size: f32,
        weight: FontWeight,
        mono: bool,
        color: Rgba,
    ) -> f32 {
        let lines = wrap_lines(text, max_w, max_lines, size, weight, mono);
        for (i, line) in lines.iter().enumerate() {
            self.draw_text_truncated(x, y + i as f32 * line_h, max_w, line, size, weight, mono, color);
        }
        lines.len() as f32 * line_h
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_glyph(&mut self, x: f32, y: f32, ch: char, size: f32, weight: FontWeight, mono: bool, color: Rgba) {
        if color.a == 0 {
            return;
        }
        let s = self.scale;
        let x = x * s;
        let y = y * s;
        let size = size * s;
        #[cfg(windows)]
        if !ch.is_ascii()
            && !matches!(
                ch,
                '\u{2019}'
                    | '\u{2018}'
                    | '\u{2013}'
                    | '\u{2014}'
                    | '\u{2026}'
                    | '\u{201C}'
                    | '\u{201D}'
                    | '→'
                    | '·'
                    | '•'
                    | '×'
                    | '✓'
            )
            && let Some(glyph) = crate::win::font::rasterize_glyph(
                ch,
                size.round().max(8.0) as u32,
                weight == FontWeight::Semibold,
                mono,
            )
        {
            let ox = x.round() as i32;
            let oy = y.round() as i32;
            let gw = glyph.width as i32;
            let gh = glyph.height as i32;
            let (min_x, min_y, max_x, max_y) = self.clip_bounds(ox, oy, ox + gw, oy + gh);
            for py in min_y..max_y {
                let row = ((py - oy) as usize) * (glyph.width as usize);
                for px in min_x..max_x {
                    let cov = glyph.alpha[row + (px - ox) as usize] as f32 / 255.0;
                    if cov > 0.004 {
                        self.blend_px_unclipped(px, py, color, cov);
                    }
                }
            }
            return;
        }
        let scale = size / 10.0;
        let gw = glyph_advance(ch, size, mono);
        let ox = if mono {
            let nat = glyph_natural_width(ch) * scale;
            x + ((gw - nat) * 0.5).max(0.0)
        } else {
            x
        };
        let mut base_x = ox.floor() as i32;
        let mut sub_x = ((ox - base_x as f32) * 8.0).round() as i32;
        if sub_x >= 8 {
            base_x += 1;
            sub_x = 0;
        }
        let mut base_y = y.floor() as i32;
        let mut sub_y = ((y - base_y as f32) * 8.0).round() as i32;
        if sub_y >= 8 {
            base_y += 1;
            sub_y = 0;
        }

        // Fast vertical/horizontal clip reject before cache lookup.
        let approx_h = (size * 1.25).ceil() as i32 + 4;
        let approx_w = gw.ceil() as i32 + 4;
        let (rx0, ry0, rx1, ry1) = self.clip_bounds(base_x - 3, base_y - 3, base_x + approx_w, base_y + approx_h);
        if rx0 >= rx1 || ry0 >= ry1 {
            return;
        }

        let key = GlyphCacheKey {
            ch,
            size_bits: size.to_bits(),
            weight: match weight {
                FontWeight::Regular => 0,
                FontWeight::Medium => 1,
                FontWeight::Semibold => 2,
            },
            mono,
            sub_x: sub_x as u8,
            sub_y: sub_y as u8,
        };
        let glyph = cached_glyph(key, size, weight, gw);
        if glyph.spans.is_empty() {
            return;
        }
        let gx0 = base_x + i32::from(glyph.min_rx);
        let gy0 = base_y + i32::from(glyph.min_ry);
        let gx1 = base_x + i32::from(glyph.max_rx) + 1;
        let gy1 = base_y + i32::from(glyph.max_ry) + 1;
        let (cx0, cy0, cx1, cy1) = self.clip_bounds(gx0, gy0, gx1, gy1);
        if cx0 >= cx1 || cy0 >= cy1 {
            return;
        }
        if gx0 >= cx0 && gx1 <= cx1 && gy0 >= cy0 && gy1 <= cy1 {
            for &(drx, dry, cov_u8) in &*glyph.spans {
                self.blend_px_unclipped(
                    base_x + i32::from(drx),
                    base_y + i32::from(dry),
                    color,
                    f32::from(cov_u8) * (1.0 / 255.0),
                );
            }
        } else {
            for &(drx, dry, cov_u8) in &*glyph.spans {
                let px = base_x + i32::from(drx);
                let py = base_y + i32::from(dry);
                if px >= cx0 && px < cx1 && py >= cy0 && py < cy1 {
                    self.blend_px_unclipped(px, py, color, f32::from(cov_u8) * (1.0 / 255.0));
                }
            }
        }
    }
}

/// Returns true for CJK wide characters (Han, Kana, Hangul, CJK punctuation, fullwidth forms).
pub(crate) fn is_cjk_wide(ch: char) -> bool {
    // Note: `\u{2E80}..=\u{9FFF}` includes CJK Radicals, CJK Punctuation (`\u{3000}..=\u{303F}`),
    // Hiragana/Katakana (`\u{3040}..=\u{30FF}`), Bopomofo, and CJK Unified Ideographs.
    matches!(
        ch,
        '\u{2E80}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{20000}'..='\u{2FA1F}'
    )
}

/// Closing punctuation that should not start a new wrapped line (CJK kinsoku).
fn is_cjk_closing_punct(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。' | '！' | '？' | '；' | '：' | '）' | '、' | '】' | '》' | '”' | '」' | '』' | '’'
    )
}

fn split_cjk_wrap_units(word: &str) -> Vec<String> {
    if !word.chars().any(is_cjk_wide) {
        return vec![word.to_string()];
    }
    let mut units: Vec<String> = Vec::new();
    let mut ascii_buf = String::new();
    for ch in word.chars() {
        if is_cjk_wide(ch) {
            if !ascii_buf.is_empty() {
                units.push(std::mem::take(&mut ascii_buf));
            }
            if is_cjk_closing_punct(ch)
                && let Some(prev) = units.last_mut()
            {
                prev.push(ch);
            } else {
                units.push(ch.to_string());
            }
        } else {
            ascii_buf.push(ch);
        }
    }
    if !ascii_buf.is_empty() {
        units.push(ascii_buf);
    }
    units
}

pub(crate) fn measure_text(text: &str, size: f32, _weight: FontWeight, mono: bool) -> f32 {
    text.chars().map(|ch| glyph_advance(ch, size, mono)).sum()
}

pub(crate) fn wrap_lines(
    text: &str,
    max_w: f32,
    max_lines: usize,
    size: f32,
    weight: FontWeight,
    mono: bool,
) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let units = split_cjk_wrap_units(word);
        for (idx, unit) in units.into_iter().enumerate() {
            let needs_space = idx == 0 && !current.is_empty();
            let candidate = if current.is_empty() {
                unit.clone()
            } else if needs_space {
                format!("{current} {unit}")
            } else {
                format!("{current}{unit}")
            };
            if measure_text(&candidate, size, weight, mono) <= max_w || current.is_empty() {
                current = candidate;
            } else if unit.chars().next().is_some_and(is_cjk_closing_punct) {
                // Never begin a new line with CJK closing punctuation.
                current = candidate;
            } else {
                lines.push(current);
                if lines.len() >= max_lines {
                    return lines;
                }
                current = unit;
            }
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    lines
}

fn glyph_advance(ch: char, size: f32, mono: bool) -> f32 {
    if is_cjk_wide(ch) {
        return 0.95 * size;
    }
    let scale = size / 10.0;
    if mono {
        return 6.0 * scale;
    }
    (glyph_natural_width(ch) + 1.15) * scale
}

fn glyph_natural_width(ch: char) -> f32 {
    if is_cjk_wide(ch) {
        return 8.35;
    }
    match ch {
        ' ' => 2.6,
        'i' | 'l' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | '`' => 1.6,
        'I' | 'j' | 't' | 'f' | 'r' | '(' | ')' | '[' | ']' => 3.0,
        '1' | '-' | '"' | '·' | '•' => 3.4,
        'm' | 'w' | 'M' | 'W' => 6.4,
        '%' | '@' | '—' => 6.2,
        'A'..='Z' => 5.2,
        '0'..='9' => 4.8,
        _ => 4.6,
    }
}

#[derive(Clone, Copy)]
enum GPrim {
    Seg(f32, f32, f32, f32),
    Arc(f32, f32, f32, f32, f32, f32),
    Dot(f32, f32, f32),
}

/// Clean geometric sans vector glyph table (em-box: cap 1.4..8.0, x-height 3.6..8.0, desc 10.0).
fn glyph_primitives(ch: char) -> &'static [GPrim] {
    use GPrim::{Arc, Dot, Seg};
    match ch {
        // Uppercase
        'A' => &[
            Seg(0.4, 8.0, 2.6, 1.4),
            Seg(2.6, 1.4, 4.8, 8.0),
            Seg(1.1, 5.7, 4.1, 5.7),
        ],
        'B' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(0.6, 1.4, 2.8, 1.4),
            Arc(2.8, 3.0, 1.8, 1.6, -90.0, 90.0),
            Seg(0.6, 4.6, 3.0, 4.6),
            Arc(3.0, 6.3, 2.0, 1.7, -90.0, 90.0),
            Seg(0.6, 8.0, 3.0, 8.0),
        ],
        'C' => &[Arc(2.9, 4.7, 2.3, 3.3, 45.0, 315.0)],
        'D' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(0.6, 1.4, 2.3, 1.4),
            Arc(2.3, 4.7, 2.5, 3.3, -90.0, 90.0),
            Seg(0.6, 8.0, 2.3, 8.0),
        ],
        'E' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(0.6, 1.4, 4.6, 1.4),
            Seg(0.6, 4.6, 4.0, 4.6),
            Seg(0.6, 8.0, 4.6, 8.0),
        ],
        'F' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(0.6, 1.4, 4.6, 1.4),
            Seg(0.6, 4.6, 3.9, 4.6),
        ],
        'G' => &[
            Arc(2.8, 4.7, 2.3, 3.3, 20.0, 320.0),
            Seg(5.0, 4.9, 5.0, 7.6),
            Seg(3.0, 4.9, 5.0, 4.9),
        ],
        'H' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(4.6, 1.4, 4.6, 8.0),
            Seg(0.6, 4.6, 4.6, 4.6),
        ],
        'I' => &[Seg(1.5, 1.4, 1.5, 8.0)],
        'J' => &[Seg(3.8, 1.4, 3.8, 6.2), Arc(2.1, 6.2, 1.7, 1.8, 0.0, 170.0)],
        'K' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(4.6, 1.4, 0.8, 5.0),
            Seg(2.0, 4.0, 4.8, 8.0),
        ],
        'L' => &[Seg(0.6, 1.4, 0.6, 8.0), Seg(0.6, 8.0, 4.6, 8.0)],
        'M' => &[
            Seg(0.6, 8.0, 0.6, 1.4),
            Seg(0.6, 1.4, 3.2, 5.8),
            Seg(3.2, 5.8, 5.8, 1.4),
            Seg(5.8, 1.4, 5.8, 8.0),
        ],
        'N' => &[
            Seg(0.6, 8.0, 0.6, 1.4),
            Seg(0.6, 1.4, 4.6, 8.0),
            Seg(4.6, 8.0, 4.6, 1.4),
        ],
        'O' => &[Arc(2.6, 4.7, 2.2, 3.3, 0.0, 360.0)],
        'P' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(0.6, 1.4, 2.8, 1.4),
            Arc(2.8, 3.1, 1.9, 1.7, -90.0, 90.0),
            Seg(0.6, 4.8, 2.8, 4.8),
        ],
        'Q' => &[Arc(2.6, 4.7, 2.2, 3.3, 0.0, 360.0), Seg(3.3, 6.4, 5.0, 8.5)],
        'R' => &[
            Seg(0.6, 1.4, 0.6, 8.0),
            Seg(0.6, 1.4, 2.8, 1.4),
            Arc(2.8, 3.1, 1.9, 1.7, -90.0, 90.0),
            Seg(0.6, 4.8, 2.8, 4.8),
            Seg(2.8, 4.8, 4.7, 8.0),
        ],
        'S' => &[
            Arc(2.6, 3.0, 2.0, 1.6, 115.0, 345.0),
            Arc(2.6, 6.3, 2.1, 1.7, -65.0, 165.0),
        ],
        'T' => &[Seg(0.2, 1.4, 5.0, 1.4), Seg(2.6, 1.4, 2.6, 8.0)],
        'U' => &[
            Seg(0.6, 1.4, 0.6, 5.8),
            Arc(2.6, 5.8, 2.0, 2.2, 0.0, 180.0),
            Seg(4.6, 5.8, 4.6, 1.4),
        ],
        'V' => &[Seg(0.4, 1.4, 2.6, 8.0), Seg(2.6, 8.0, 4.8, 1.4)],
        'W' => &[
            Seg(0.3, 1.4, 1.6, 8.0),
            Seg(1.6, 8.0, 3.2, 3.6),
            Seg(3.2, 3.6, 4.8, 8.0),
            Seg(4.8, 8.0, 6.1, 1.4),
        ],
        'X' => &[Seg(0.5, 1.4, 4.7, 8.0), Seg(4.7, 1.4, 0.5, 8.0)],
        'Y' => &[
            Seg(0.4, 1.4, 2.6, 4.8),
            Seg(4.8, 1.4, 2.6, 4.8),
            Seg(2.6, 4.8, 2.6, 8.0),
        ],
        'Z' => &[
            Seg(0.5, 1.4, 4.7, 1.4),
            Seg(4.7, 1.4, 0.5, 8.0),
            Seg(0.5, 8.0, 4.7, 8.0),
        ],

        // Lowercase
        'a' => &[
            Arc(2.3, 4.8, 1.9, 1.3, 210.0, 360.0),
            Seg(4.2, 4.8, 4.2, 8.0),
            Arc(2.3, 6.8, 1.9, 1.2, 0.0, 360.0),
        ],
        'b' => &[Seg(0.6, 1.2, 0.6, 8.0), Arc(2.4, 5.8, 1.9, 2.2, 0.0, 360.0)],
        'c' => &[Arc(2.6, 5.8, 2.0, 2.2, 42.0, 318.0)],
        'd' => &[Seg(4.2, 1.2, 4.2, 8.0), Arc(2.3, 5.8, 1.9, 2.2, 0.0, 360.0)],
        'e' => &[Seg(0.5, 5.6, 4.3, 5.6), Arc(2.4, 5.8, 1.9, 2.2, 38.0, 360.0)],
        'f' => &[
            Arc(2.4, 2.2, 1.1, 1.0, 180.0, 330.0),
            Seg(1.3, 2.2, 1.3, 8.0),
            Seg(0.3, 3.8, 2.7, 3.8),
        ],
        'g' => &[
            Arc(2.3, 5.8, 1.9, 2.1, 0.0, 360.0),
            Seg(4.2, 3.7, 4.2, 8.4),
            Arc(2.3, 8.4, 1.9, 1.5, 0.0, 165.0),
        ],
        'h' => &[
            Seg(0.6, 1.2, 0.6, 8.0),
            Arc(2.4, 5.2, 1.8, 1.6, 180.0, 360.0),
            Seg(4.2, 5.2, 4.2, 8.0),
        ],
        'i' => &[Dot(0.8, 1.7, 1.15), Seg(0.8, 3.7, 0.8, 8.0)],
        'j' => &[
            Dot(2.0, 1.7, 1.15),
            Seg(2.0, 3.7, 2.0, 8.6),
            Arc(1.0, 8.6, 1.0, 1.2, 0.0, 145.0),
        ],
        'k' => &[
            Seg(0.6, 1.2, 0.6, 8.0),
            Seg(4.1, 3.7, 0.8, 6.0),
            Seg(1.8, 5.3, 4.3, 8.0),
        ],
        'l' => &[Seg(0.8, 1.2, 0.8, 8.0)],
        'm' => &[
            Seg(0.5, 3.7, 0.5, 8.0),
            Arc(1.9, 5.0, 1.4, 1.4, 180.0, 360.0),
            Seg(3.3, 5.0, 3.3, 8.0),
            Arc(4.6, 5.0, 1.3, 1.4, 180.0, 360.0),
            Seg(5.9, 5.0, 5.9, 8.0),
        ],
        'n' => &[
            Seg(0.6, 3.7, 0.6, 8.0),
            Arc(2.4, 5.2, 1.8, 1.6, 180.0, 360.0),
            Seg(4.2, 5.2, 4.2, 8.0),
        ],
        'o' => &[Arc(2.3, 5.8, 1.9, 2.2, 0.0, 360.0)],
        'p' => &[Seg(0.6, 3.7, 0.6, 10.0), Arc(2.4, 5.8, 1.9, 2.1, 0.0, 360.0)],
        'q' => &[Seg(4.2, 3.7, 4.2, 10.0), Arc(2.3, 5.8, 1.9, 2.1, 0.0, 360.0)],
        'r' => &[Seg(0.6, 3.7, 0.6, 8.0), Arc(2.2, 5.1, 1.6, 1.5, 185.0, 310.0)],
        's' => &[
            Arc(2.3, 4.7, 1.7, 1.1, 110.0, 345.0),
            Arc(2.3, 6.9, 1.8, 1.1, -65.0, 165.0),
        ],
        't' => &[
            Seg(1.3, 1.8, 1.3, 7.2),
            Arc(2.2, 7.2, 0.9, 0.8, 60.0, 180.0),
            Seg(0.2, 3.7, 2.6, 3.7),
        ],
        'u' => &[
            Seg(0.6, 3.7, 0.6, 6.4),
            Arc(2.4, 6.4, 1.8, 1.6, 0.0, 180.0),
            Seg(4.2, 3.7, 4.2, 8.0),
        ],
        'v' => &[Seg(0.4, 3.7, 2.3, 8.0), Seg(2.3, 8.0, 4.2, 3.7)],
        'w' => &[
            Seg(0.3, 3.7, 1.5, 8.0),
            Seg(1.5, 8.0, 3.1, 4.8),
            Seg(3.1, 4.8, 4.7, 8.0),
            Seg(4.7, 8.0, 5.9, 3.7),
        ],
        'x' => &[Seg(0.5, 3.7, 4.1, 8.0), Seg(4.1, 3.7, 0.5, 8.0)],
        'y' => &[Seg(0.4, 3.7, 2.3, 8.0), Seg(4.2, 3.7, 1.5, 10.0)],
        'z' => &[
            Seg(0.5, 3.7, 4.1, 3.7),
            Seg(4.1, 3.7, 0.5, 8.0),
            Seg(0.5, 8.0, 4.1, 8.0),
        ],

        // Digits
        '0' => &[Arc(2.4, 4.7, 2.0, 3.3, 0.0, 360.0), Seg(1.3, 6.8, 3.5, 2.6)],
        '1' => &[
            Seg(1.0, 2.6, 2.1, 1.4),
            Seg(2.1, 1.4, 2.1, 8.0),
            Seg(0.9, 8.0, 3.2, 8.0),
        ],
        '2' => &[
            Arc(2.4, 3.1, 1.9, 1.7, 195.0, 385.0),
            Seg(4.1, 3.8, 0.5, 8.0),
            Seg(0.5, 8.0, 4.4, 8.0),
        ],
        '3' => &[
            Arc(2.3, 3.0, 1.9, 1.6, 210.0, 450.0),
            Arc(2.3, 6.3, 2.0, 1.7, -90.0, 155.0),
        ],
        '4' => &[
            Seg(3.6, 8.0, 3.6, 1.4),
            Seg(3.6, 1.4, 0.4, 5.8),
            Seg(0.4, 5.8, 4.5, 5.8),
        ],
        '5' => &[
            Seg(4.2, 1.4, 0.9, 1.4),
            Seg(0.9, 1.4, 0.7, 4.4),
            Arc(2.4, 6.1, 2.0, 1.9, -115.0, 155.0),
        ],
        '6' => &[
            Arc(2.5, 4.7, 2.0, 3.3, 180.0, 325.0),
            Arc(2.4, 6.1, 1.9, 1.9, 0.0, 360.0),
        ],
        '7' => &[Seg(0.5, 1.4, 4.4, 1.4), Seg(4.4, 1.4, 1.6, 8.0)],
        '8' => &[Arc(2.4, 3.0, 1.7, 1.6, 0.0, 360.0), Arc(2.4, 6.3, 1.9, 1.7, 0.0, 360.0)],
        '9' => &[Arc(2.4, 3.3, 1.9, 1.9, 0.0, 360.0), Arc(2.3, 4.7, 2.0, 3.3, 0.0, 145.0)],

        // Punctuation & symbols
        '.' => &[Dot(0.8, 7.6, 1.2)],
        ',' => &[Dot(0.8, 7.5, 1.1), Seg(0.9, 7.6, 0.4, 9.0)],
        ':' => &[Dot(0.8, 4.2, 1.15), Dot(0.8, 7.5, 1.15)],
        ';' => &[Dot(0.8, 4.2, 1.15), Dot(0.8, 7.5, 1.1), Seg(0.9, 7.6, 0.4, 9.0)],
        '!' => &[Seg(0.8, 1.4, 0.8, 5.7), Dot(0.8, 7.6, 1.2)],
        '?' => &[
            Arc(2.2, 2.9, 1.6, 1.5, 195.0, 435.0),
            Seg(2.3, 4.4, 2.3, 5.7),
            Dot(2.3, 7.6, 1.2),
        ],
        '-' | '–' => &[Seg(0.4, 5.2, 3.0, 5.2)],
        '—' => &[Seg(0.4, 5.2, 5.6, 5.2)],
        '_' => &[Seg(0.2, 8.8, 4.4, 8.8)],
        '+' => &[Seg(0.5, 5.2, 4.1, 5.2), Seg(2.3, 3.4, 2.3, 7.0)],
        '=' => &[Seg(0.5, 4.2, 4.1, 4.2), Seg(0.5, 6.2, 4.1, 6.2)],
        '/' => &[Seg(3.8, 1.4, 0.8, 8.4)],
        '\\' => &[Seg(0.8, 1.4, 3.8, 8.4)],
        '|' => &[Seg(0.8, 1.2, 0.8, 8.6)],
        '(' => &[Arc(2.4, 4.9, 1.5, 3.9, 110.0, 250.0)],
        ')' => &[Arc(0.6, 4.9, 1.5, 3.9, -70.0, 70.0)],
        '[' => &[
            Seg(2.2, 1.2, 0.8, 1.2),
            Seg(0.8, 1.2, 0.8, 8.6),
            Seg(0.8, 8.6, 2.2, 8.6),
        ],
        ']' => &[
            Seg(0.8, 1.2, 2.2, 1.2),
            Seg(2.2, 1.2, 2.2, 8.6),
            Seg(2.2, 8.6, 0.8, 8.6),
        ],
        '<' => &[Seg(3.8, 2.8, 0.8, 5.2), Seg(0.8, 5.2, 3.8, 7.6)],
        '>' => &[Seg(0.8, 2.8, 3.8, 5.2), Seg(3.8, 5.2, 0.8, 7.6)],
        '\'' | '‘' | '’' => &[Seg(0.8, 1.4, 0.8, 3.1)],
        '"' | '“' | '”' => &[Seg(0.9, 1.4, 0.9, 3.1), Seg(2.5, 1.4, 2.5, 3.1)],
        '%' => &[
            Arc(1.4, 2.6, 1.0, 1.0, 0.0, 360.0),
            Seg(4.9, 1.5, 1.1, 8.0),
            Arc(4.6, 6.8, 1.0, 1.0, 0.0, 360.0),
        ],
        '&' => &[
            Arc(2.2, 2.8, 1.2, 1.2, 0.0, 360.0),
            Arc(2.1, 6.4, 1.7, 1.6, 40.0, 320.0),
            Seg(1.3, 3.7, 4.4, 8.0),
        ],
        '$' => &[
            Seg(2.4, 0.8, 2.4, 8.8),
            Arc(2.4, 3.1, 1.7, 1.4, 110.0, 345.0),
            Arc(2.4, 6.1, 1.8, 1.5, -65.0, 165.0),
        ],
        '@' => &[
            Arc(3.1, 5.2, 1.3, 1.5, 0.0, 360.0),
            Seg(4.4, 3.8, 4.4, 6.6),
            Arc(3.1, 5.0, 2.6, 3.2, 55.0, 365.0),
        ],
        '#' => &[
            Seg(1.5, 1.6, 0.9, 8.0),
            Seg(3.6, 1.6, 3.0, 8.0),
            Seg(0.3, 3.8, 4.4, 3.8),
            Seg(0.2, 6.0, 4.2, 6.0),
        ],
        '·' => &[Dot(1.6, 5.0, 1.3)],
        '•' => &[Dot(1.7, 5.0, 2.1)],
        '…' => &[Dot(0.7, 7.6, 1.1), Dot(2.3, 7.6, 1.1), Dot(3.9, 7.6, 1.1)],
        '✓' => &[Seg(0.5, 5.2, 1.9, 7.4), Seg(1.9, 7.4, 4.4, 2.4)],
        '✕' | '×' => &[Seg(0.8, 3.2, 3.8, 6.8), Seg(3.8, 3.2, 0.8, 6.8)],
        '→' => &[
            Seg(0.4, 5.0, 4.2, 5.0),
            Seg(2.8, 3.4, 4.2, 5.0),
            Seg(2.8, 6.6, 4.2, 5.0),
        ],
        _ => &[
            Seg(0.8, 2.2, 3.6, 2.2),
            Seg(3.6, 2.2, 3.6, 7.6),
            Seg(3.6, 7.6, 0.8, 7.6),
            Seg(0.8, 7.6, 0.8, 2.2),
        ],
    }
}

#[inline]
fn fast_hypot(dx: f32, dy: f32) -> f32 {
    (dx * dx + dy * dy).sqrt()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphCacheKey {
    ch: char,
    size_bits: u32,
    weight: u8,
    mono: bool,
    sub_x: u8,
    sub_y: u8,
}

struct CachedGlyph {
    spans: Box<[(i16, i16, u8)]>,
    min_rx: i16,
    min_ry: i16,
    max_rx: i16,
    max_ry: i16,
}

#[derive(Clone, Copy)]
enum FlatPrim {
    Seg {
        ax: f32,
        ay: f32,
        abx: f32,
        aby: f32,
        inv_len2: f32,
    },
    Dot {
        cx: f32,
        cy: f32,
        rad: f32,
    },
}

#[inline]
fn flat_seg(ax: f32, ay: f32, bx: f32, by: f32) -> FlatPrim {
    let abx = bx - ax;
    let aby = by - ay;
    let len2 = abx * abx + aby * aby;
    let inv_len2 = if len2 <= 1e-6 { 0.0 } else { 1.0 / len2 };
    FlatPrim::Seg {
        ax,
        ay,
        abx,
        aby,
        inv_len2,
    }
}

fn rasterize_glyph(key: GlyphCacheKey, size: f32, weight: FontWeight, gw: f32) -> CachedGlyph {
    let prims = glyph_primitives(key.ch);
    if prims.is_empty() {
        return CachedGlyph {
            spans: Box::new([]),
            min_rx: 0,
            min_ry: 0,
            max_rx: -1,
            max_ry: -1,
        };
    }
    let stroke = match weight {
        FontWeight::Regular => (size * 0.056).max(0.56),
        FontWeight::Medium => (size * 0.066).max(0.66),
        FontWeight::Semibold => (size * 0.078).max(0.78),
    };
    let scale = size / 10.0;
    let fx0 = f32::from(key.sub_x) * 0.125;
    let fy0 = f32::from(key.sub_y) * 0.125;

    // Pre-flatten all segments & arc chords once before the pixel loop.
    let mut flat = Vec::with_capacity(24);
    for prim in prims {
        match *prim {
            GPrim::Seg(ax, ay, bx, by) => {
                flat.push(flat_seg(
                    fx0 + ax * scale,
                    fy0 + ay * scale,
                    fx0 + bx * scale,
                    fy0 + by * scale,
                ));
            }
            GPrim::Dot(cx, cy, rm) => {
                flat.push(FlatPrim::Dot {
                    cx: fx0 + cx * scale,
                    cy: fy0 + cy * scale,
                    rad: stroke * rm,
                });
            }
            GPrim::Arc(cx, cy, rx, ry, a0_deg, a1_deg) => {
                const STEPS: usize = 10;
                let acx = fx0 + cx * scale;
                let acy = fy0 + cy * scale;
                let arx = rx * scale;
                let ary = ry * scale;
                let a0 = a0_deg.to_radians();
                let a1 = a1_deg.to_radians();
                let mut prev_x = acx + arx * a0.cos();
                let mut prev_y = acy + ary * a0.sin();
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let ang = a0 + (a1 - a0) * t;
                    let nx = acx + arx * ang.cos();
                    let ny = acy + ary * ang.sin();
                    flat.push(flat_seg(prev_x, prev_y, nx, ny));
                    prev_x = nx;
                    prev_y = ny;
                }
            }
        }
    }

    let min_x = (fx0 - stroke - 1.5).floor() as i32;
    let min_y = (fy0 - stroke - 1.5).floor() as i32;
    let max_x = (fx0 + gw + stroke + 2.0).ceil() as i32;
    let max_y = (fy0 + size * 1.15 + stroke + 1.5).ceil() as i32;

    let mut spans = Vec::with_capacity(64);
    let mut min_rx = i16::MAX;
    let mut min_ry = i16::MAX;
    let mut max_rx = i16::MIN;
    let mut max_ry = i16::MIN;

    for ry in min_y..max_y {
        let fy = ry as f32 + 0.5;
        for rx in min_x..max_x {
            let fx = rx as f32 + 0.5;
            let mut best = f32::INFINITY;
            for prim in &flat {
                let d = match *prim {
                    FlatPrim::Seg {
                        ax,
                        ay,
                        abx,
                        aby,
                        inv_len2,
                    } => {
                        let dist = if inv_len2 == 0.0 {
                            fast_hypot(fx - ax, fy - ay)
                        } else {
                            let t = (((fx - ax) * abx + (fy - ay) * aby) * inv_len2).clamp(0.0, 1.0);
                            fast_hypot(fx - (ax + abx * t), fy - (ay + aby * t))
                        };
                        dist - stroke
                    }
                    FlatPrim::Dot { cx, cy, rad } => fast_hypot(fx - cx, fy - cy) - rad,
                };
                if d < best {
                    best = d;
                }
            }
            if best < 0.55 {
                let cov_u8 = ((0.55 - best).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                if cov_u8 > 0 {
                    let sx = rx as i16;
                    let sy = ry as i16;
                    spans.push((sx, sy, cov_u8));
                    if sx < min_rx {
                        min_rx = sx;
                    }
                    if sx > max_rx {
                        max_rx = sx;
                    }
                    if sy < min_ry {
                        min_ry = sy;
                    }
                    if sy > max_ry {
                        max_ry = sy;
                    }
                }
            }
        }
    }

    if spans.is_empty() {
        CachedGlyph {
            spans: Box::new([]),
            min_rx: 0,
            min_ry: 0,
            max_rx: -1,
            max_ry: -1,
        }
    } else {
        CachedGlyph {
            spans: spans.into_boxed_slice(),
            min_rx,
            min_ry,
            max_rx,
            max_ry,
        }
    }
}

fn cached_glyph(key: GlyphCacheKey, size: f32, weight: FontWeight, gw: f32) -> std::rc::Rc<CachedGlyph> {
    thread_local! {
        static GLYPH_CACHE: std::cell::RefCell<std::collections::HashMap<GlyphCacheKey, std::rc::Rc<CachedGlyph>>> =
            std::cell::RefCell::new(std::collections::HashMap::with_capacity(512));
    }
    GLYPH_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(hit) = map.get(&key) {
            return std::rc::Rc::clone(hit);
        }
        if map.len() > 4096 {
            map.clear();
        }
        let built = std::rc::Rc::new(rasterize_glyph(key, size, weight, gw));
        map.insert(key, std::rc::Rc::clone(&built));
        built
    })
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-6 {
        return fast_hypot(px - ax, py - ay);
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0);
    let qx = ax + abx * t;
    let qy = ay + aby * t;
    fast_hypot(px - qx, py - qy)
}

fn sd_triangle(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    let d1 = dist_to_segment(px, py, a.0, a.1, b.0, b.1);
    let d2 = dist_to_segment(px, py, b.0, b.1, c.0, c.1);
    let d3 = dist_to_segment(px, py, c.0, c.1, a.0, a.1);
    let d = d1.min(d2).min(d3);
    let s1 = (px - b.0) * (a.1 - b.1) - (a.0 - b.0) * (py - b.1);
    let s2 = (px - c.0) * (b.1 - c.1) - (b.0 - c.0) * (py - c.1);
    let s3 = (px - a.0) * (c.1 - a.1) - (c.0 - a.0) * (py - a.1);
    let inside = (s1 >= 0.0 && s2 >= 0.0 && s3 >= 0.0) || (s1 <= 0.0 && s2 <= 0.0 && s3 <= 0.0);
    if inside { -d } else { d }
}

// ---------------------------------------------------------------------------
// Zero-Dependency Standard PNG Encoder (IHDR + Sub-Filtered Fixed-Huffman IDAT + IEND)
// ---------------------------------------------------------------------------

pub(crate) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let stride = (width * 4) as usize;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for y in 0..height as usize {
        let row = &rgba[y * stride..(y + 1) * stride];
        raw.push(1); // PNG filter type 1: Sub (bpp = 4)
        for i in 0..stride {
            let left = if i >= 4 { row[i - 4] } else { 0 };
            raw.push(row[i].wrapping_sub(left));
        }
    }
    let compressed = zlib_compress_fixed(&raw);

    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    write_png_chunk(&mut out, *b"IHDR", &ihdr);
    write_png_chunk(&mut out, *b"IDAT", &compressed);
    write_png_chunk(&mut out, *b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFF_u32;
    crc = crc32_update(crc, &kind);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for chunk in bytes.chunks(5552) {
        for &b in chunk {
            s1 += u32::from(b);
            s2 += s1;
        }
        s1 %= MOD;
        s2 %= MOD;
    }
    (s2 << 16) | s1
}

/// RFC 1950 zlib stream wrapping a single RFC 1951 fixed-Huffman deflate block
/// with distance-1 RLE compression (turns Sub-filtered flat UI spans into ~30 KB PNGs!).
fn zlib_compress_fixed(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 6 + 16);
    // Zlib header: CMF = 0x78 (deflate, 32K window), FLG = 0x01 (check bits valid)
    out.push(0x78);
    out.push(0x01);

    let mut bw = BitWriter::new(&mut out);
    bw.write_bits(1, 1); // BFINAL = 1
    bw.write_bits(1, 2); // BTYPE = 01 (fixed Huffman)

    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        bw.write_lit_len(u16::from(b));
        i += 1;
        // Compress repeated byte runs (especially 0x00 runs from PNG Sub filter!)
        let mut run = 0usize;
        while i + run < data.len() && data[i + run] == b && run < 258 {
            run += 1;
        }
        if run >= 3 {
            bw.write_match_dist1(run);
            i += run;
        }
    }
    bw.write_lit_len(256); // End of block
    bw.flush();

    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    buf: u32,
    nbits: u8,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self { out, buf: 0, nbits: 0 }
    }

    fn write_bits(&mut self, val: u32, count: u8) {
        self.buf |= val << self.nbits;
        self.nbits += count;
        while self.nbits >= 8 {
            self.out.push((self.buf & 0xFF) as u8);
            self.buf >>= 8;
            self.nbits -= 8;
        }
    }

    fn write_huff_msb(&mut self, code: u16, bits: u8) {
        let mut rev = 0u32;
        for i in 0..bits {
            rev = (rev << 1) | u32::from((code >> i) & 1);
        }
        self.write_bits(rev, bits);
    }

    fn write_lit_len(&mut self, sym: u16) {
        match sym {
            0..=143 => self.write_huff_msb(0x30 + sym, 8),
            144..=255 => self.write_huff_msb(0x190 + (sym - 144), 9),
            256..=279 => self.write_huff_msb(sym - 256, 7),
            280..=287 => self.write_huff_msb(0xC0 + (sym - 280), 8),
            _ => unreachable!(),
        }
    }

    fn write_match_dist1(&mut self, len: usize) {
        // RFC 1951 §3.2.5 length codes 257..=285
        const TABLE: [(u16, usize, u8); 29] = [
            (257, 3, 0),
            (258, 4, 0),
            (259, 5, 0),
            (260, 6, 0),
            (261, 7, 0),
            (262, 8, 0),
            (263, 9, 0),
            (264, 10, 0),
            (265, 11, 1),
            (266, 13, 1),
            (267, 15, 1),
            (268, 17, 1),
            (269, 19, 2),
            (270, 23, 2),
            (271, 27, 2),
            (272, 31, 2),
            (273, 35, 3),
            (274, 43, 3),
            (275, 51, 3),
            (276, 59, 3),
            (277, 67, 4),
            (278, 83, 4),
            (279, 99, 4),
            (280, 115, 4),
            (281, 131, 5),
            (282, 163, 5),
            (283, 195, 5),
            (284, 227, 5),
            (285, 258, 0),
        ];
        let mut chosen = TABLE[0];
        for &(code, base, extra) in &TABLE {
            if len >= base {
                chosen = (code, base, extra);
            } else {
                break;
            }
        }
        self.write_lit_len(chosen.0);
        if chosen.2 > 0 {
            self.write_bits((len - chosen.1) as u32, chosen.2);
        }
        // Distance code 0 (5 bits = 00000) represents distance = 1 with 0 extra bits!
        self.write_bits(0, 5);
    }

    fn flush(mut self) {
        if self.nbits > 0 {
            self.out.push((self.buf & 0xFF) as u8);
            self.buf = 0;
            self.nbits = 0;
        }
    }
}

#[cfg(test)]
mod picker_click_tests {
    use super::*;

    #[test]
    fn clicking_provider_picker_cycles_to_gemini_and_syncs_key_account() {
        let mut s = SettingsState {
            pane: SettingsPane::Models,
            ..Default::default()
        };
        assert_eq!(s.provider, "OpenAI");
        assert_eq!(s.key_account, "OPENAI_API_KEY");

        let (_img, layout) = render_settings_rgba(&s, ThemeMode::Dark);
        let provider_hit = layout
            .hit_regions
            .iter()
            .find(|r| r.id == "models:provider")
            .expect("models:provider hit region must exist");
        let cx = provider_hit.rect.x + provider_hit.rect.w * 0.5;
        let cy = provider_hit.rect.y + provider_hit.rect.h * 0.5;

        // OpenAI -> Anthropic -> Gemini
        let eff1 = s.on_mouse_down(cx, cy, &layout);
        assert_eq!(s.provider, "Anthropic");
        assert_eq!(s.key_account, "ANTHROPIC_API_KEY");
        assert!(eff1.contains(&SettingsEffect::BrainSettingsChanged));

        let eff2 = s.on_mouse_down(cx, cy, &layout);
        assert_eq!(s.provider, "Gemini");
        assert_eq!(s.model, "gemini-3.1-flash-lite");
        assert_eq!(s.key_account, "GEMINI_API_KEY");
        assert!(eff2.contains(&SettingsEffect::BrainSettingsChanged));
    }

    #[test]
    fn clicking_key_account_and_voice_pickers_cycles_cleanly() {
        let mut s = SettingsState {
            pane: SettingsPane::Models,
            ..Default::default()
        };
        let (_img, layout) = render_settings_rgba(&s, ThemeMode::Dark);
        let acct_hit = layout
            .hit_regions
            .iter()
            .find(|r| r.id == "models:key_account")
            .expect("models:key_account hit region must exist");
        let before = s.key_account.clone();
        let _ = s.on_mouse_down(
            acct_hit.rect.x + acct_hit.rect.w * 0.5,
            acct_hit.rect.y + acct_hit.rect.h * 0.5,
            &layout,
        );
        assert_ne!(s.key_account, before);

        s.pane = SettingsPane::Voice;
        let (_img, vlayout) = render_settings_rgba(&s, ThemeMode::Dark);
        for id in ["voice:microphone", "voice:live_provider", "voice:voice_name"] {
            assert!(
                vlayout.hit_regions.iter().any(|r| r.id == id),
                "missing hit region {id}"
            );
        }
    }

    #[test]
    fn render_settings_rgba_scaled_125_scales_buffer_and_keeps_logical_layout() {
        let s = sample_settings_state(SettingsPane::Models);
        let (img1, layout1) = render_settings_rgba(&s, ThemeMode::Light);
        let (img_hi, layout_hi) = render_settings_rgba_scaled(&s, ThemeMode::Light, 1.25);

        assert_eq!(
            (img1.width, img1.height),
            (SETTINGS_WINDOW_WIDTH, SETTINGS_WINDOW_HEIGHT)
        );
        assert_eq!(
            (img_hi.width, img_hi.height),
            (
                (SETTINGS_WINDOW_WIDTH as f32 * 1.25).round() as u32,
                (SETTINGS_WINDOW_HEIGHT as f32 * 1.25).round() as u32
            )
        );
        assert_eq!(img_hi.pixels.len(), (img_hi.width * img_hi.height * 4) as usize);
        assert_eq!(layout1.hit_regions, layout_hi.hit_regions);
        assert!((layout1.content_height - layout_hi.content_height).abs() < f32::EPSILON);

        // Clamp guardrails (below 1.0 -> 1.0, above 4.0 -> 4.0)
        let (img_low, _) = render_settings_rgba_scaled(&s, ThemeMode::Dark, 0.25);
        assert_eq!(
            (img_low.width, img_low.height),
            (SETTINGS_WINDOW_WIDTH, SETTINGS_WINDOW_HEIGHT)
        );
        let (img_cap, _) = render_settings_rgba_scaled(&s, ThemeMode::Dark, 8.0);
        assert_eq!(
            (img_cap.width, img_cap.height),
            (SETTINGS_WINDOW_WIDTH * 4, SETTINGS_WINDOW_HEIGHT * 4)
        );
    }

    #[test]
    fn cjk_measurement_and_wrap_lines_respect_wide_glyphs_and_closing_punct() {
        assert!(is_cjk_wide('中'));
        assert!(is_cjk_wide('あ'));
        assert!(is_cjk_wide('한'));
        assert!(is_cjk_wide('，'));
        assert!(!is_cjk_wide('A'));

        let size = 12.0;
        let cjk_w = measure_text("你好世界", size, FontWeight::Regular, false);
        assert!((cjk_w - 4.0 * 0.95 * size).abs() < 0.01);

        let text = "请打开设置页面，检查模型配置并保存更改。";
        let max_w = 5.0 * 0.95 * size + 1.0; // fits ~5 wide chars per line
        let lines = wrap_lines(text, max_w, 8, size, FontWeight::Regular, false);
        assert!(lines.len() >= 3, "expected CJK text to wrap cleanly, got {lines:?}");
        for line in &lines {
            let first = line.chars().next().unwrap();
            assert!(
                !is_cjk_closing_punct(first),
                "line must not start with closing punctuation: {line:?} in {lines:?}"
            );
        }
        assert_eq!(lines.concat(), text);
    }

    #[test]
    fn clicking_model_preset_chip_and_decider_picker_updates_state_and_emits_effect() {
        assert_eq!(
            model_presets_for_provider("Gemini"),
            &["gemini-2.5-flash", "gemini-2.5-pro", "gemini-3.1-flash-lite"]
        );
        assert_eq!(
            model_presets_for_provider("OpenAI"),
            &["gpt-6-luna", "gpt-5.4-mini", "o4-mini"]
        );
        assert_eq!(
            model_presets_for_provider("Anthropic"),
            &["claude-sonnet-4-6", "claude-haiku-4-5", "claude-opus-4-6"]
        );
        assert_eq!(
            model_presets_for_provider("Ollama"),
            &["qwen2.5-vl:7b", "llama3.2-vision"]
        );
        assert!(model_presets_for_provider("Demo").is_empty());

        let mut s = SettingsState {
            pane: SettingsPane::Models,
            provider: "Gemini".into(),
            model: "gemini-3.1-flash-lite".into(),
            decider_model: String::new(),
            ..Default::default()
        };
        let (_img, layout) = render_settings_rgba(&s, ThemeMode::Light);

        // Verify no hit-region overlaps among planner controls, preset chips, and decider controls
        let preset_hit = layout
            .rect_of("models:preset:gemini-2.5-flash")
            .expect("models:preset:gemini-2.5-flash hit region must exist");
        let decider_hit = layout
            .rect_of("models:decider")
            .expect("models:decider hit region must exist");
        let decider_field = layout
            .rect_of("models:decider_model")
            .expect("models:decider_model hit region must exist");
        assert!(decider_hit.right() <= decider_field.x);
        assert!(preset_hit.bottom() < decider_hit.y);

        // 1-click preset chip sets model and emits BrainSettingsChanged
        let eff = s.on_mouse_down(
            preset_hit.x + preset_hit.w * 0.5,
            preset_hit.y + preset_hit.h * 0.5,
            &layout,
        );
        assert_eq!(s.model, "gemini-2.5-flash");
        assert!(eff.contains(&SettingsEffect::BrainSettingsChanged));

        // Clicking models:decider cycles "" -> "local" -> ""
        let eff_d1 = s.on_mouse_down(
            decider_hit.x + decider_hit.w * 0.5,
            decider_hit.y + decider_hit.h * 0.5,
            &layout,
        );
        assert_eq!(s.decider_model, "local");
        assert!(eff_d1.contains(&SettingsEffect::BrainSettingsChanged));

        let eff_d2 = s.on_mouse_down(
            decider_hit.x + decider_hit.w * 0.5,
            decider_hit.y + decider_hit.h * 0.5,
            &layout,
        );
        assert_eq!(s.decider_model, "");
        assert!(eff_d2.contains(&SettingsEffect::BrainSettingsChanged));
    }
}
