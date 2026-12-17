//! Central observable `AppState`, settings persistence (`%LOCALAPPDATA%\Freefall\settings.json`),
//! live `Disclosure` / `DisclosureConsent`, brain lifecycle & owner token, pending
//! requests, onboarding resume state, `LaunchAtLogin`, and `TaskBook`.
//!
//! 1:1 Rust port of macOS `AppState.swift`, `AppState+FirstModel.swift`,
//! `AppState+Report.swift`, `Disclosure.swift`, and `Companion.swift`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use freefall_client_core::owner::{self, Role};
use freefall_client_core::protocol::{DEFAULT_BRAIN_URL, Mode};

use crate::state::creds::{
    CredentialStore, DEFAULT_KEY_PRESENCE_TTL, KeyPresence, MemoryCredentialStore, child_brain_env, keys_fingerprint,
};
use crate::state::diagnostics::{BrainLogs, DiagnosticReport, LastTaskSummary, MAX_LOG_BYTES, ReportFacts};
use crate::state::json::{JsonValue, default_local_app_data_dir, now_epoch_secs, write_atomic_private};
use crate::state::memory::{MemoryPolicy, MemoryStore};
use crate::state::models::{
    AgentAccount, AgentCli, ChatGptSignIn, LiveProviders, LocalSpeechModel, ModelChoice, ModelOffer, ModelPicks,
    SettingsChange, brain_key_accounts, effective_mode, every_key_account, external_brain_note, is_loopback_host,
    local_endpoint, provider_named, provider_spec, session_url_valid, settings_change, voice_serve_arguments,
};
use crate::state::readiness::{InputKind, InputReadiness, Permissions, ReadinessProblem, ReadinessStatus};
use crate::state::shortcuts::{CompanionSettings, Shortcut, SystemShortcuts, WindowsInputProbe};
use crate::state::task_book::{ClockReportInput, HistoryStore, Step, TaskBook, TaskRecord, TaskUpdateInput};
use crate::state::update::UpdateStateStore;

// ------------------------------------------------------------------ Shared UI & Session Enums

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureMode {
    #[default]
    Screen,
    App,
}

impl CaptureMode {
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureMode::Screen => "screen",
            CaptureMode::App => "app",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "screen" => Some(CaptureMode::Screen),
            "app" | "window" => Some(CaptureMode::App),
            _ => None,
        }
    }
}

/// All 8 Buddy states matching macOS `BuddyState` (§3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuddyState {
    #[default]
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
    Error,
    Done,
}

impl BuddyState {
    pub fn from_wire_label(label: &str) -> Self {
        match label.trim().to_ascii_lowercase().as_str() {
            "" | "idle" => BuddyState::Idle,
            "listening" => BuddyState::Listening,
            "thinking" => BuddyState::Thinking,
            "working" => BuddyState::Working,
            "waiting" | "waiting for you" => BuddyState::Waiting,
            "paused" => BuddyState::Paused,
            "error" => BuddyState::Error,
            "done" => BuddyState::Done,
            _ => BuddyState::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuddySpeed {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl BuddySpeed {
    pub fn as_str(self) -> &'static str {
        match self {
            BuddySpeed::Slow => "slow",
            BuddySpeed::Normal => "normal",
            BuddySpeed::Fast => "fast",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "slow" => Some(BuddySpeed::Slow),
            "normal" => Some(BuddySpeed::Normal),
            "fast" => Some(BuddySpeed::Fast),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerTolerance {
    Sensitive,
    #[default]
    Standard,
    Assistive,
}

impl PointerTolerance {
    pub fn as_str(self) -> &'static str {
        match self {
            PointerTolerance::Sensitive => "sensitive",
            PointerTolerance::Standard => "standard",
            PointerTolerance::Assistive => "assistive",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sensitive" => Some(PointerTolerance::Sensitive),
            "standard" => Some(PointerTolerance::Standard),
            "assistive" => Some(PointerTolerance::Assistive),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpeechEngine {
    #[default]
    System,
    OpenAi,
}

impl SpeechEngine {
    pub fn as_str(self) -> &'static str {
        match self {
            SpeechEngine::System => "system",
            SpeechEngine::OpenAi => "openai",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "system" => Some(SpeechEngine::System),
            "openai" => Some(SpeechEngine::OpenAi),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionStatus {
    #[default]
    Off,
    Connecting,
    Connected,
    Unreachable(String),
}

/// The brain sends `"Listening"` while resting even when the mic is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuBarActivity {
    pub label: BuddyState,
    pub microphone_open: bool,
}

impl MenuBarActivity {
    pub fn display_label(self) -> BuddyState {
        if matches!(self.label, BuddyState::Idle | BuddyState::Listening) {
            if self.microphone_open {
                BuddyState::Listening
            } else {
                BuddyState::Idle
            }
        } else {
            self.label
        }
    }

    pub fn is_active(self) -> bool {
        self.microphone_open
            || matches!(
                self.label,
                BuddyState::Thinking | BuddyState::Working | BuddyState::Waiting
            )
    }
}

/// A queued user request waiting for a verified connected session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingText {
    pub text: String,
    pub replay: bool,
}

impl PendingText {
    pub fn new(text: impl Into<String>, replay: bool) -> Self {
        Self {
            text: text.into(),
            replay,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DemoState {
    #[default]
    Idle,
    Running,
    Done {
        planned: usize,
        said: String,
    },
    Failed(String),
}

// ------------------------------------------------------------------ LaunchAtLogin abstraction

/// OS login-item service (`win::startup::WinStartupService` on Windows, fake in tests).
pub trait LoginItemService: Send + Sync {
    fn is_enabled(&self) -> bool;
    fn enable(&self) -> Result<(), String>;
    fn disable(&self) -> Result<(), String>;
}

/// Launch-at-sign-in wrapper (`LaunchAtLogin` in `FreefallClient/Companion.swift`).
pub struct LaunchAtLogin {
    service: Box<dyn LoginItemService>,
    pub last_error: Option<String>,
}

impl LaunchAtLogin {
    pub fn new(service: Box<dyn LoginItemService>) -> Self {
        Self {
            service,
            last_error: None,
        }
    }

    pub fn is_on(&self) -> bool {
        self.service.is_enabled()
    }

    pub fn set(&mut self, on: bool) -> bool {
        self.last_error = None;
        let res = if on && !self.is_on() {
            self.service.enable()
        } else if !on && self.is_on() {
            self.service.disable()
        } else {
            Ok(())
        };
        match res {
            Ok(()) => true,
            Err(_) => {
                self.last_error = Some(if on {
                    "Could not turn on launch at sign-in.".into()
                } else {
                    "Could not turn off launch at sign-in.".into()
                });
                false
            }
        }
    }
}

// ------------------------------------------------------------------ Disclosure & Consent

/// What Freefall shares and with whom (`Disclosure.swift` 1:1 port).
pub struct Disclosure;

impl Disclosure {
    pub const UNKNOWN_SPEECH_SPEC: &'static str = "unknown-speech-to-text";
    pub const PRIVATE_MODE_HINT: &'static str = "Private mode sends only the windows of one app you pick.";
    pub const MEMORY_SENT: &'static str = "Memory is on: your requests also carry a short list of your recent tasks and stated preferences, kept only on this computer in ~/.freefall.";
    pub const MEMORY_LOCAL: &'static str =
        "Memory is on: your recent tasks and stated preferences stay on this computer in ~/.freefall.";

    pub fn company(vendor: &str) -> Option<&'static str> {
        match vendor.to_ascii_lowercase().as_str() {
            "openrouter" => Some("OpenRouter"),
            "openai" | "openai-responses" | "openai-realtime" | "realtime" | "openai-decisions" | "decisions"
            | "chatgpt" | "codex" => Some("OpenAI"),
            "anthropic" | "claude" => Some("Anthropic"),
            "gemini" | "google" | "gemini-live" | "gemini-duplex" | "gemini-computer-use" => Some("Google"),
            "deepseek" => Some("DeepSeek"),
            "dashscope" | "qwen" | "qwen-omni" => Some("Alibaba Cloud"),
            "vercel" => Some("Vercel"),
            "groq" => Some("Groq"),
            "jev" | "typesafe" => Some("TypeSafe"),
            _ => None,
        }
    }

    pub fn model_company(model: &str) -> Option<&'static str> {
        let (prefix, _) = model.split_once('/')?;
        match prefix.to_ascii_lowercase().as_str() {
            "google" => Some("Google"),
            "openai" => Some("OpenAI"),
            "anthropic" => Some("Anthropic"),
            "meta-llama" | "meta" => Some("Meta"),
            "mistralai" | "mistral" => Some("Mistral"),
            "qwen" => Some("Alibaba Cloud"),
            "x-ai" | "xai" => Some("xAI"),
            "deepseek" => Some("DeepSeek"),
            "moonshotai" => Some("Moonshot AI"),
            "z-ai" => Some("Zhipu AI"),
            "amazon" => Some("Amazon"),
            "microsoft" => Some("Microsoft"),
            "cohere" => Some("Cohere"),
            _ => None,
        }
    }

    /// `"OpenAI"`, or for a router forwarding to another company: `"OpenRouter (Google model)"`.
    pub fn planner_name(provider: &str, model: Option<&str>) -> Option<String> {
        let company = Self::company(provider_named(provider).vendor)?;
        if let Some(m) = model
            && let Some(routed) = Self::model_company(m)
            && routed != company
        {
            return Some(format!("{company} ({routed} model)"));
        }
        Some(company.to_string())
    }

    pub fn recipient(spec: Option<&str>, base_url: impl Fn(&str) -> Option<String>) -> Option<String> {
        let raw = spec?.trim();
        if raw.is_empty() {
            return None;
        }
        if raw == Self::UNKNOWN_SPEECH_SPEC {
            return Some("an unknown speech-to-text service".into());
        }
        let (vendor_raw, rest_raw) = raw.split_once(':').unwrap_or((raw, ""));
        let vendor = vendor_raw.trim().to_ascii_lowercase();
        let rest = rest_raw.trim();
        const OFFLINE: &[&str] = &[
            "local",
            "heuristic",
            "none",
            "fake",
            "off",
            "whisper-local",
            "parakeet",
            "canary",
            "whisper",
        ];
        if OFFLINE.contains(&vendor.as_str()) {
            return None;
        }
        if vendor == "structured" {
            return Self::recipient(Some(rest), base_url);
        }
        if (vendor == "jev" || vendor == "typesafe") && rest.to_ascii_lowercase().starts_with("openrouter:") {
            return Some("OpenRouter".into());
        }
        let self_hosted_label = match vendor.as_str() {
            "ollama" => Some("Ollama"),
            "lmstudio" => Some("LM Studio"),
            "vllm" => Some("vLLM"),
            "nemotron" => Some("Nemotron"),
            "openai-compatible" => Some("model"),
            _ => None,
        };
        if let Some(label) = self_hosted_label {
            return Self::remote_server(base_url(&vendor).as_deref(), label);
        }
        let Some(company) = Self::company(&vendor) else {
            return Some(vendor);
        };
        if let Some(routed) = Self::model_company(rest)
            && routed != company
        {
            return Some(format!("{company} ({routed} model)"));
        }
        Some(company.to_string())
    }

    pub fn remote_server(base_url: Option<&str>, label: &str) -> Option<String> {
        let raw = base_url?.trim();
        if raw.is_empty() {
            return None;
        }
        let host = extract_url_host(raw);
        if host.is_empty() {
            return Some(format!("the {label} server at {raw}"));
        }
        if is_loopback_host(host) {
            None
        } else {
            Some(format!("the {label} server at {host}"))
        }
    }

    pub fn decider_company(spec: Option<&str>) -> Option<&'static str> {
        let raw = spec?.trim();
        if raw.is_empty() {
            return None;
        }
        let (vendor_raw, rest) = raw.split_once(':').unwrap_or((raw, ""));
        match vendor_raw.to_ascii_lowercase().as_str() {
            "gemini-decision" | "gemini" => Some("Google"),
            "jev" | "typesafe" => {
                if rest.to_ascii_lowercase().starts_with("openrouter:") {
                    Some("OpenRouter")
                } else {
                    Some("TypeSafe")
                }
            }
            "structured" => {
                let inner = rest.split(':').next().unwrap_or("");
                if inner.eq_ignore_ascii_case("openai") {
                    None
                } else {
                    Self::company(inner)
                }
            }
            _ => None,
        }
    }

    /// Compute the deduplicated ordered recipient list for the active configuration.
    #[allow(clippy::too_many_arguments)]
    pub fn recipients(
        provider: &str,
        model: Option<&str>,
        live_provider: Option<&str>,
        openai_key: bool,
        local_base_url: Option<&str>,
        voice_local: bool,
        decider: Option<&str>,
        brain_specs: &[String],
        base_url: impl Fn(&str) -> Option<String>,
    ) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |name: Option<String>| {
            if let Some(n) = name
                && !out.contains(&n)
            {
                out.push(n);
            }
        };
        add(Self::planner_name(provider, model));
        if provider_named(provider).vendor == "ollama" {
            add(Self::remote_server(local_base_url, "Ollama"));
        }
        if !voice_local
            && let Some(live) = live_provider
            && let Some(vendor) = live.split(':').next()
        {
            add(Self::company(vendor).map(String::from));
        }
        add(Self::decider_company(decider).map(String::from));
        if openai_key {
            add(Some("OpenAI".into()));
        }
        for spec in brain_specs {
            add(Self::recipient(Some(spec), &base_url));
        }
        out
    }

    /// Read a vendor's custom base URL from env (`FREEFALL_<VENDOR>_BASE_URL`) or TOML config.
    pub fn base_url(vendor: &str, env: &BTreeMap<String, String>, config_text: Option<&str>) -> Option<String> {
        let key = format!("FREEFALL_{}_BASE_URL", vendor.to_ascii_uppercase().replace('-', "_"));
        if let Some(v) = env.get(&key).filter(|v| !v.is_empty()) {
            return Some(v.clone());
        }
        toml_config_value("base_urls", vendor, config_text)
    }

    pub fn decider_spec(env: &BTreeMap<String, String>, config_text: Option<&str>) -> Option<String> {
        if let Some(v) = env.get("FREEFALL_DECIDER").filter(|v| !v.is_empty()) {
            return Some(v.clone());
        }
        toml_config_value("", "decider", config_text)
    }

    pub fn list(names: &[String]) -> String {
        match names.len() {
            0 => String::new(),
            1 => names[0].clone(),
            n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
        }
    }

    pub fn first_run(recipients: &[String], voice_local: bool, memory_on: bool) -> String {
        if recipients.is_empty() {
            let base = "Freefall reads your screen, your voice and the text of the app you are using on this computer only, while it is running.";
            return if memory_on {
                format!("{base} {}", Self::MEMORY_LOCAL)
            } else {
                base.into()
            };
        }
        let base = if voice_local {
            format!(
                "Freefall sends your screen and the text of the app you are using to {}, while it is running. Your voice stays on this computer.",
                Self::list(recipients)
            )
        } else {
            format!(
                "Freefall sends your screen, your voice and the text of the app you are using to {}, while it is running.",
                Self::list(recipients)
            )
        };
        if memory_on {
            format!("{base} {}", Self::MEMORY_SENT)
        } else {
            base
        }
    }

    pub fn new_recipients_line(new: &[String]) -> Option<String> {
        (!new.is_empty()).then(|| format!("New since you last agreed: {}.", Self::list(new)))
    }

    /// Live tray/popover title:
    /// - Active: `"Screen → OpenAI"`, `"Screen → OpenRouter (Google model)"`, `"Notepad → OpenAI"`
    /// - Idle: `"Shared with OpenAI when you ask"`
    /// - Local only: `"Stays on this computer"`
    /// - Private with no app: `"Private: no app picked"`
    pub fn menu_bar_title(
        capture: CaptureMode,
        target_app: Option<&str>,
        recipients: &[String],
        active: bool,
    ) -> String {
        let app = target_app.filter(|a| !a.is_empty());
        if capture == CaptureMode::App && app.is_none() {
            return "Private: no app picked".into();
        }
        if recipients.is_empty() {
            return "Stays on this computer".into();
        }
        if !active {
            return format!("Shared with {} when you ask", Self::list(recipients));
        }
        let subject = if capture == CaptureMode::Screen {
            "Screen"
        } else {
            app.unwrap_or("")
        };
        format!("{subject} → {}", recipients.join(", "))
    }

    pub fn indicator(
        capture: CaptureMode,
        target_app: Option<&str>,
        recipients: &[String],
        active: bool,
        voice_local: bool,
    ) -> String {
        let stays = if voice_local {
            "; your voice stays on this computer"
        } else {
            ""
        };
        match capture {
            CaptureMode::Screen => {
                if recipients.is_empty() {
                    return "Your screen, voice and app text stay on this computer".into();
                }
                if voice_local {
                    if active {
                        format!("Sending your screen and app text to {}{stays}", Self::list(recipients))
                    } else {
                        format!(
                            "Shared with {} when you ask: your screen and app text{stays}",
                            Self::list(recipients)
                        )
                    }
                } else if active {
                    format!("Sending your screen, voice and app text to {}", Self::list(recipients))
                } else {
                    format!(
                        "Shared with {} when you ask: your screen, voice and app text",
                        Self::list(recipients)
                    )
                }
            }
            CaptureMode::App => {
                let Some(app) = target_app.filter(|a| !a.is_empty()) else {
                    return "Private mode: pick an app to share in Settings".into();
                };
                if recipients.is_empty() {
                    return format!("Private: only {app}, and it stays on this computer");
                }
                if active {
                    format!("Private: sending only {app} to {}{stays}", Self::list(recipients))
                } else {
                    format!(
                        "Private: {app} only, shared with {} when you ask{stays}",
                        Self::list(recipients)
                    )
                }
            }
        }
    }
}

fn extract_url_host(raw: &str) -> &str {
    let rest = raw.split_once("://").map_or(raw, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if let Some(after) = host_port.strip_prefix('[') {
        return after.split(']').next().unwrap_or("");
    }
    host_port.split(':').next().unwrap_or("")
}

fn toml_config_value(wanted_section: &str, wanted_key: &str, config_text: Option<&str>) -> Option<String> {
    let text = config_text?;
    let mut section = String::new();
    let dotted = if wanted_section.is_empty() {
        wanted_key.to_string()
    } else {
        format!("{wanted_section}.{wanted_key}")
    };
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']' || c == ' ').to_string();
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim().replace('"', "");
        let value = v_raw.trim().trim_matches(|c| c == '"' || c == '\'');
        if (section == wanted_section && key == wanted_key) || (section.is_empty() && key == dotted) {
            return (!value.is_empty()).then(|| value.to_string());
        }
    }
    None
}

/// Set of accepted disclosure recipients (`Disclosure.Consent` in `Disclosure.swift`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisclosureConsent {
    accepted: Option<BTreeSet<String>>,
}

impl DisclosureConsent {
    pub fn new(accepted: Option<BTreeSet<String>>) -> Self {
        Self { accepted }
    }

    pub fn accepted(&self) -> Option<&BTreeSet<String>> {
        self.accepted.as_ref()
    }

    pub fn unaccepted(&self, recipients: &[String]) -> Vec<String> {
        let empty = BTreeSet::new();
        let set = self.accepted.as_ref().unwrap_or(&empty);
        recipients.iter().filter(|r| !set.contains(*r)).cloned().collect()
    }

    /// True once accepted at least once AND every current recipient is covered.
    /// An empty recipient list (local only) still requires the initial acceptance.
    pub fn covers(&self, recipients: &[String]) -> bool {
        self.accepted.is_some() && self.unaccepted(recipients).is_empty()
    }

    pub fn accept(&mut self, recipients: &[String]) {
        let set = self.accepted.get_or_insert_with(BTreeSet::new);
        for r in recipients {
            set.insert(r.clone());
        }
    }

    pub fn stored(&self) -> Option<Vec<String>> {
        self.accepted.as_ref().map(|s| s.iter().cloned().collect())
    }

    pub fn load(
        stored: Option<Vec<String>>,
        legacy_accepted: bool,
        legacy_recipients: impl FnOnce() -> Vec<String>,
    ) -> Self {
        if let Some(list) = stored {
            return Self::new(Some(list.into_iter().collect()));
        }
        if legacy_accepted {
            Self::new(Some(legacy_recipients().into_iter().collect()))
        } else {
            Self::default()
        }
    }
}

// ------------------------------------------------------------------ PersistedSettings (`settings.json`)

/// All user settings persisted in `%LOCALAPPDATA%\Freefall\settings.json`.
/// Never contains API keys or owner tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct PersistedSettings {
    pub mode: Mode,
    pub brain_url: String,
    pub provider: String,
    pub model: String,
    pub provider_picked_for_me: bool,
    pub drive_consent: bool,
    pub confirm_risky: bool,
    /// Clamped to `1..=10`, default `3`.
    pub countdown: u8,
    pub show_buddy: bool,
    pub follow_cursor: bool,
    pub speed: f64,
    pub let_model_see_freefall: bool,
    pub drawing_on: bool,
    pub drawings_visible: bool,
    pub cursor_speed: BuddySpeed,
    pub onboarded: bool,
    pub onboarding_resume_step: Option<String>,
    pub capture_mode: CaptureMode,
    pub private_app: String,
    pub disclosure_recipients: Option<Vec<String>>,
    pub auto_start_brain: bool,
    pub update_daily: bool,
    pub update_last_check: Option<f64>,
    pub voice_local: bool,
    pub voice_language: String,
    pub speech_model: String,
    pub live_provider: String,
    pub voice_on: bool,
    pub voice_engine: SpeechEngine,
    pub voice_name: String,
    pub voice_rate: f64,
    pub pointer_tolerance: PointerTolerance,
    pub companion: CompanionSettings,
}

impl Default for PersistedSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Background,
            brain_url: DEFAULT_BRAIN_URL.to_string(),
            provider: ModelChoice::DEFAULT_PROVIDER.to_string(),
            model: ModelChoice::default_model(),
            provider_picked_for_me: true,
            drive_consent: false,
            confirm_risky: true,
            countdown: 3,
            show_buddy: true,
            follow_cursor: true,
            speed: 0.5,
            let_model_see_freefall: false,
            drawing_on: true,
            drawings_visible: true,
            cursor_speed: BuddySpeed::Normal,
            onboarded: false,
            onboarding_resume_step: None,
            capture_mode: CaptureMode::Screen,
            private_app: String::new(),
            disclosure_recipients: None,
            auto_start_brain: true,
            update_daily: false,
            update_last_check: None,
            voice_local: false,
            voice_language: String::new(),
            speech_model: String::new(),
            live_provider: LiveProviders::APP_DEFAULT.to_string(),
            voice_on: false,
            voice_engine: SpeechEngine::System,
            voice_name: String::new(),
            voice_rate: 0.5,
            pointer_tolerance: PointerTolerance::Standard,
            companion: CompanionSettings::default(),
        }
    }
}

impl PersistedSettings {
    pub fn default_path() -> PathBuf {
        default_local_app_data_dir().join("settings.json")
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("mode".into(), JsonValue::String(self.mode.as_str().into()));
        m.insert("brainURL".into(), JsonValue::String(self.brain_url.clone()));
        m.insert("provider".into(), JsonValue::String(self.provider.clone()));
        m.insert("model".into(), JsonValue::String(self.model.clone()));
        m.insert(
            "providerPickedForMe".into(),
            JsonValue::Bool(self.provider_picked_for_me),
        );
        m.insert("driveConsent".into(), JsonValue::Bool(self.drive_consent));
        m.insert("confirmRisky".into(), JsonValue::Bool(self.confirm_risky));
        m.insert("countdown".into(), JsonValue::Int(self.countdown.clamp(1, 10) as i64));
        m.insert("showBuddy".into(), JsonValue::Bool(self.show_buddy));
        m.insert("followCursor".into(), JsonValue::Bool(self.follow_cursor));
        m.insert("speed".into(), JsonValue::Float(self.speed));
        m.insert("seeFreefall".into(), JsonValue::Bool(self.let_model_see_freefall));
        m.insert("drawingOn".into(), JsonValue::Bool(self.drawing_on));
        m.insert("drawingsVisible".into(), JsonValue::Bool(self.drawings_visible));
        m.insert(
            "cursorSpeed".into(),
            JsonValue::String(self.cursor_speed.as_str().into()),
        );
        m.insert("onboarded".into(), JsonValue::Bool(self.onboarded));
        if let Some(step) = &self.onboarding_resume_step {
            m.insert("onboardingStep".into(), JsonValue::String(step.clone()));
        }
        m.insert(
            "captureMode".into(),
            JsonValue::String(self.capture_mode.as_str().into()),
        );
        m.insert("privateApp".into(), JsonValue::String(self.private_app.clone()));
        if let Some(recs) = &self.disclosure_recipients {
            m.insert(
                "disclosureRecipients".into(),
                JsonValue::Array(recs.iter().cloned().map(JsonValue::String).collect()),
            );
        }
        m.insert("autoStartBrain".into(), JsonValue::Bool(self.auto_start_brain));
        m.insert("updateDailyCheck".into(), JsonValue::Bool(self.update_daily));
        if let Some(ts) = self.update_last_check {
            m.insert("updateLastCheck".into(), JsonValue::Float(ts));
        }
        m.insert("voiceLocal".into(), JsonValue::Bool(self.voice_local));
        m.insert("voiceLanguage".into(), JsonValue::String(self.voice_language.clone()));
        m.insert("speechModel".into(), JsonValue::String(self.speech_model.clone()));
        m.insert("liveProvider".into(), JsonValue::String(self.live_provider.clone()));
        m.insert("voiceOn".into(), JsonValue::Bool(self.voice_on));
        m.insert(
            "voiceEngine".into(),
            JsonValue::String(self.voice_engine.as_str().into()),
        );
        m.insert("voiceName".into(), JsonValue::String(self.voice_name.clone()));
        m.insert("voiceRate".into(), JsonValue::Float(self.voice_rate));
        m.insert(
            "pointerTolerance".into(),
            JsonValue::String(self.pointer_tolerance.as_str().into()),
        );
        m.insert("companion".into(), self.companion.to_json());
        JsonValue::Object(m)
    }

    pub fn from_json(
        v: &JsonValue,
        probe: WindowsInputProbe,
        key_saved: impl Fn(&str) -> bool,
        picks: &ModelPicks,
    ) -> (
        Self,
        bool, /* talk_moved */
        bool, /* legacy_disclosure_accepted */
    ) {
        let mut s = Self::default();
        let Some(obj) = v.as_object() else {
            let (comp, moved) = CompanionSettings::load_with_migration(None, probe);
            s.companion = comp;
            let (prov, mdl) = ModelChoice::first_working(key_saved, ChatGptSignIn::Unchecked, &[], picks);
            s.provider = prov;
            s.model = mdl;
            s.provider_picked_for_me = true;
            return (s, moved, false);
        };

        let (comp, moved) = CompanionSettings::load_with_migration(obj.get("companion"), probe);
        s.companion = comp;

        if let Some(m) = obj.get("mode").and_then(JsonValue::as_str).and_then(Mode::parse) {
            s.mode = m;
        }
        if let Some(u) = obj.get("brainURL").and_then(JsonValue::as_str) {
            s.brain_url = u.to_string();
        }

        let existing_install = obj.get("onboarded").and_then(JsonValue::as_bool).unwrap_or(false)
            || obj.contains_key("model")
            || obj.contains_key("disclosureRecipients")
            || obj.contains_key("disclosureAccepted");

        if let Some(saved_prov) = obj.get("provider").and_then(JsonValue::as_str) {
            s.provider = saved_prov.to_string();
            s.model = obj
                .get("model")
                .and_then(JsonValue::as_str)
                .map(String::from)
                .unwrap_or_else(|| provider_named(saved_prov).default_model.to_string());
            s.provider_picked_for_me = obj
                .get("providerPickedForMe")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
        } else if existing_install {
            s.provider = "OpenAI".to_string();
            s.model = obj
                .get("model")
                .and_then(JsonValue::as_str)
                .unwrap_or("gpt-6-luna")
                .to_string();
            s.provider_picked_for_me = false;
        } else {
            let (prov, mdl) = ModelChoice::first_working(key_saved, ChatGptSignIn::Unchecked, &[], picks);
            s.provider = prov;
            s.model = mdl;
            s.provider_picked_for_me = true;
        }

        s.drive_consent = obj.get("driveConsent").and_then(JsonValue::as_bool).unwrap_or(false);
        s.confirm_risky = obj.get("confirmRisky").and_then(JsonValue::as_bool).unwrap_or(true);
        s.countdown = obj
            .get("countdown")
            .and_then(JsonValue::as_i64)
            .unwrap_or(3)
            .clamp(1, 10) as u8;
        s.show_buddy = obj.get("showBuddy").and_then(JsonValue::as_bool).unwrap_or(true);
        s.follow_cursor = obj.get("followCursor").and_then(JsonValue::as_bool).unwrap_or(true);
        s.speed = obj.get("speed").and_then(JsonValue::as_f64).unwrap_or(0.5);
        s.let_model_see_freefall = obj.get("seeFreefall").and_then(JsonValue::as_bool).unwrap_or(false);
        s.drawing_on = obj.get("drawingOn").and_then(JsonValue::as_bool).unwrap_or(true);
        s.drawings_visible = obj.get("drawingsVisible").and_then(JsonValue::as_bool).unwrap_or(true);
        if let Some(cs) = obj
            .get("cursorSpeed")
            .and_then(JsonValue::as_str)
            .and_then(BuddySpeed::parse)
        {
            s.cursor_speed = cs;
        }
        s.onboarded = obj.get("onboarded").and_then(JsonValue::as_bool).unwrap_or(false);
        s.onboarding_resume_step = obj.get("onboardingStep").and_then(JsonValue::as_str).map(String::from);
        if let Some(cm) = obj
            .get("captureMode")
            .and_then(JsonValue::as_str)
            .and_then(CaptureMode::parse)
        {
            s.capture_mode = cm;
        }
        s.private_app = obj
            .get("privateApp")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        s.disclosure_recipients = obj
            .get("disclosureRecipients")
            .and_then(JsonValue::as_array)
            .map(|a| a.iter().filter_map(JsonValue::as_str).map(String::from).collect());
        let legacy_accepted = obj
            .get("disclosureAccepted")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        s.auto_start_brain = obj.get("autoStartBrain").and_then(JsonValue::as_bool).unwrap_or(true);
        s.update_daily = obj
            .get("updateDailyCheck")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        s.update_last_check = obj.get("updateLastCheck").and_then(JsonValue::as_f64);
        s.voice_local = obj.get("voiceLocal").and_then(JsonValue::as_bool).unwrap_or(false);
        s.voice_language = obj
            .get("voiceLanguage")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        s.speech_model = LocalSpeechModel::named(obj.get("speechModel").and_then(JsonValue::as_str))
            .map(|m| m.id.to_string())
            .unwrap_or_default();
        s.live_provider = LiveProviders::for_app(obj.get("liveProvider").and_then(JsonValue::as_str));
        s.voice_on = obj.get("voiceOn").and_then(JsonValue::as_bool).unwrap_or(false);
        if let Some(ve) = obj
            .get("voiceEngine")
            .and_then(JsonValue::as_str)
            .and_then(SpeechEngine::parse)
        {
            s.voice_engine = ve;
        }
        s.voice_name = obj
            .get("voiceName")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        s.voice_rate = obj
            .get("voiceRate")
            .and_then(JsonValue::as_f64)
            .unwrap_or(0.5)
            .clamp(0.0, 1.0);
        if let Some(pt) = obj
            .get("pointerTolerance")
            .and_then(JsonValue::as_str)
            .and_then(PointerTolerance::parse)
        {
            s.pointer_tolerance = pt;
        }
        if !s.drive_consent && s.mode == Mode::Drive {
            s.mode = Mode::Background;
        }
        (s, moved, legacy_accepted)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let text = self.to_json().to_pretty_string();
        write_atomic_private(path, text.as_bytes())
    }
}

// ------------------------------------------------------------------ Brain launch plan & session handshake

/// Result of preparing an owned brain child process launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrainLaunchPlan {
    pub provider_spec: String,
    pub voice_args: Vec<String>,
    pub child_env: BTreeMap<String, String>,
    pub owner_token: String,
    pub keys_fingerprint: [u8; 32],
}

/// Actions returned when `session.created` passes owner proof & disclosure verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCreatedOutcome {
    Ready {
        memory_context: String,
        queued_requests: Vec<PendingText>,
    },
    OwnerProofFailed(String),
    NeedsDisclosure(Vec<String>),
}

/// Outcome of [`AppState::ask`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskOutcome {
    Empty,
    Blocked(ReadinessProblem),
    SendNow(PendingText),
    QueuedAndConnect,
}

// ------------------------------------------------------------------ Central Observable AppState

type ChangeListener = Box<dyn Fn(u64) + Send + Sync>;

/// Central observable Windows desktop app state unifying settings persistence,
/// credentials, brain lifecycle & owner token, live disclosure, pending requests,
/// onboarding resume state, memory, readiness, updates, and 6-clock `TaskBook`.
pub struct AppState {
    pub settings: PersistedSettings,
    pub settings_path: PathBuf,
    pub readiness_path: PathBuf,
    pub history_store: HistoryStore,
    pub memory: MemoryStore,
    pub update_store: UpdateStateStore,
    pub creds: Arc<dyn CredentialStore>,
    key_presence: KeyPresence,
    pub consent: DisclosureConsent,

    // Observable runtime state
    pub status: ConnectionStatus,
    pub label: BuddyState,
    pub tasks: Vec<TaskRecord>,
    pub draft: String,
    pub listening: bool,
    pub live: bool,
    pub wants_live: bool,
    pub live_detail: Option<String>,
    pub needs_disclosure: bool,
    pub brain_note: Option<String>,
    pub update_note: Option<String>,
    pub shortcut_note: Option<String>,
    pub open_shortcut_note: Option<String>,
    pub talk_moved_note: Option<String>,
    pub answer: Option<String>,
    pub answer_note: Option<String>,
    pub answer_is_problem: bool,
    pub chatgpt_sign_in: ChatGptSignIn,
    pub agent_accounts: BTreeMap<AgentCli, AgentAccount>,
    pub demo: DemoState,
    pub first_look: bool,
    pub quiet_sessions: bool,
    pub pending_text: Vec<PendingText>,
    pub forced_mode: Option<Mode>,

    // Brain lifecycle & owner proof state (memory-only; NEVER persisted!)
    pub brain_running: bool,
    pub brain_session: Option<String>,
    owner_token: Option<String>,
    pub brain_keys_fingerprint: Option<[u8; 32]>,
    pub brain_reports_voice_local: Option<bool>,
    pub brain_reports_decider: Option<String>,
    pub brain_reports_specs: Vec<String>,
    remembered_task_ids: BTreeSet<String>,

    // Optional overrides for offline testing (env & brain config TOML)
    pub process_env: BTreeMap<String, String>,
    pub brain_config_text: Option<String>,

    // Monotonic observable revision + change subscribers
    revision: u64,
    listeners: Vec<ChangeListener>,
}

impl AppState {
    /// Load `AppState` from explicit paths and a [`CredentialStore`] (ideal for
    /// both production startup and isolated tests / `--self-test`).
    pub fn load(
        settings_path: PathBuf,
        history_path: PathBuf,
        readiness_path: PathBuf,
        memory_dir: PathBuf,
        update_profile_dir: PathBuf,
        creds: Arc<dyn CredentialStore>,
        input_probe: WindowsInputProbe,
    ) -> Self {
        let creds_for_cache = creds.clone();
        let key_presence = KeyPresence::new(
            DEFAULT_KEY_PRESENCE_TTL,
            Box::new(move |acc: &str| creds_for_cache.has(acc)) as Box<dyn Fn(&str) -> bool + Send + Sync>,
        );
        let picks = ModelPicks::builtin();

        let (settings, talk_moved, legacy_accepted) = match fs::read_to_string(&settings_path)
            .ok()
            .and_then(|t| JsonValue::parse(&t).ok())
        {
            Some(val) => PersistedSettings::from_json(&val, input_probe, |acc| key_presence.has(acc), picks),
            None => {
                let mut s = PersistedSettings::default();
                let (comp, moved) = CompanionSettings::load_with_migration(None, input_probe);
                s.companion = comp;
                let (prov, mdl) =
                    ModelChoice::first_working(|acc| key_presence.has(acc), ChatGptSignIn::Unchecked, &[], picks);
                s.provider = prov;
                s.model = mdl;
                s.provider_picked_for_me = true;
                (s, moved, false)
            }
        };

        let history_store = HistoryStore::new(history_path);
        let tasks = history_store.load();
        let memory = MemoryStore::new(memory_dir);
        let update_store = UpdateStateStore::new(update_profile_dir);
        let talk_moved_note =
            talk_moved.then(|| SystemShortcuts::moved_note(&Shortcut::default_talk(), &Shortcut::fallback_talk()));

        let mut state = Self {
            settings,
            settings_path,
            readiness_path,
            history_store,
            memory,
            update_store,
            creds,
            key_presence,
            consent: DisclosureConsent::default(),
            status: ConnectionStatus::Off,
            label: BuddyState::Idle,
            tasks,
            draft: String::new(),
            listening: false,
            live: false,
            wants_live: false,
            live_detail: None,
            needs_disclosure: false,
            brain_note: None,
            update_note: None,
            shortcut_note: None,
            open_shortcut_note: None,
            talk_moved_note,
            answer: None,
            answer_note: None,
            answer_is_problem: false,
            chatgpt_sign_in: ChatGptSignIn::Unchecked,
            agent_accounts: BTreeMap::new(),
            demo: DemoState::Idle,
            first_look: false,
            quiet_sessions: false,
            pending_text: Vec::new(),
            forced_mode: None,
            brain_running: false,
            brain_session: None,
            owner_token: None,
            brain_keys_fingerprint: None,
            brain_reports_voice_local: None,
            brain_reports_decider: None,
            brain_reports_specs: Vec::new(),
            remembered_task_ids: BTreeSet::new(),
            process_env: BTreeMap::new(),
            brain_config_text: None,
            revision: 0,
            listeners: Vec::new(),
        };

        let stored_consent = state.settings.disclosure_recipients.clone();
        state.consent = DisclosureConsent::load(stored_consent, legacy_accepted, || state.recipients(false));
        if legacy_accepted {
            state.settings.disclosure_recipients = state.consent.stored();
            let _ = state.save_settings();
        }
        if talk_moved {
            let _ = state.save_settings();
        }
        state
    }

    /// Create an isolated in-memory/tempdir `AppState` for tests or `--self-test`.
    pub fn isolated(root: &Path) -> Self {
        Self::load(
            root.join("settings.json"),
            root.join("history.json"),
            root.join("readiness.json"),
            root.join(".freefall"),
            root.to_path_buf(),
            Arc::new(MemoryCredentialStore::new()),
            WindowsInputProbe::default(),
        )
    }

    // ------------------------------------------------------------------ Observability

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Subscribe to state change notifications (receives monotonic revision number).
    pub fn subscribe(&mut self, listener: impl Fn(u64) + Send + Sync + 'static) {
        self.listeners.push(Box::new(listener));
    }

    fn notify_changed(&mut self) {
        self.revision = self.revision.saturating_add(1);
        let rev = self.revision;
        for cb in &self.listeners {
            cb(rev);
        }
    }

    pub fn save_settings(&self) -> Result<(), String> {
        self.settings.save_to(&self.settings_path)
    }

    // ------------------------------------------------------------------ Settings setters

    pub fn set_mode(&mut self, mode: Mode) {
        if mode == Mode::Drive && !self.settings.drive_consent {
            self.settings.mode = Mode::Background;
        } else {
            self.settings.mode = mode;
        }
        let _ = self.save_settings();
        self.notify_changed();
    }

    pub fn set_drive_consent(&mut self, consent: bool) {
        self.settings.drive_consent = consent;
        if !consent && self.settings.mode == Mode::Drive {
            self.settings.mode = Mode::Background;
        }
        let _ = self.save_settings();
        self.notify_changed();
    }

    pub fn set_countdown(&mut self, secs: u8) {
        self.settings.countdown = secs.clamp(1, 10);
        let _ = self.save_settings();
        self.notify_changed();
    }

    pub fn set_onboarding_resume_step(&mut self, step: Option<String>) {
        self.settings.onboarding_resume_step = step;
        let _ = self.save_settings();
        self.notify_changed();
    }

    pub fn set_onboarded(&mut self, onboarded: bool) {
        self.settings.onboarded = onboarded;
        if onboarded {
            self.settings.onboarding_resume_step = None;
        }
        let _ = self.save_settings();
        self.notify_changed();
    }

    pub fn set_capture_mode(&mut self, capture_mode: CaptureMode, private_app: Option<String>) {
        self.settings.capture_mode = capture_mode;
        if let Some(app) = private_app {
            self.settings.private_app = app;
        }
        let _ = self.save_settings();
        self.notify_changed();
    }

    pub fn set_companion(&mut self, companion: CompanionSettings) {
        self.settings.companion = companion;
        let _ = self.save_settings();
        self.notify_changed();
    }

    // ------------------------------------------------------------------ Credentials & Models

    pub fn key_is_saved(&self, account: &str) -> bool {
        self.key_presence.has(account)
    }

    /// Save an API key into the [`CredentialStore`] (NEVER into `settings.json`),
    /// invalidate `KeyPresence`, and switch off Demo if currently on Demo.
    pub fn save_api_key(&mut self, account: &str, secret: &str) -> Result<SettingsChange, String> {
        self.creds.save(account, secret)?;
        self.key_presence.clear();
        if let Some(next_provider) = ModelChoice::provider_after_saving_key(&self.settings.provider, account) {
            self.settings.provider = next_provider.to_string();
            self.settings.model = ModelChoice::preselected_model(next_provider, ModelPicks::builtin());
            self.settings.provider_picked_for_me = false;
            let _ = self.save_settings();
        }
        let change = self.settings_change();
        self.notify_changed();
        Ok(change)
    }

    pub fn delete_api_key(&mut self, account: &str) -> Result<bool, String> {
        let deleted = self.creds.delete(account)?;
        self.key_presence.clear();
        self.notify_changed();
        Ok(deleted)
    }

    pub fn choose_model(&mut self, provider: &str, model: Option<&str>) -> SettingsChange {
        self.settings.provider_picked_for_me = false;
        self.settings.provider = provider.to_string();
        self.settings.model = model
            .map(String::from)
            .unwrap_or_else(|| ModelChoice::preselected_model(provider, ModelPicks::builtin()));
        let _ = self.save_settings();
        let change = self.settings_change();
        self.notify_changed();
        change
    }

    /// Refine auto-selected first model once slow probes (Codex, Ollama) finish.
    /// Does nothing if the user already made an explicit model choice.
    pub fn refine_first_model(&mut self, chatgpt: ChatGptSignIn, ollama_models: &[String], picks: &ModelPicks) -> bool {
        self.chatgpt_sign_in = chatgpt;
        if !self.settings.provider_picked_for_me {
            self.notify_changed();
            return false;
        }
        let (prov, mdl) = ModelChoice::first_working(|acc| self.key_is_saved(acc), chatgpt, ollama_models, picks);
        let changed = prov != self.settings.provider || mdl != self.settings.model;
        if changed {
            self.settings.provider = prov;
            self.settings.model = mdl;
            let _ = self.save_settings();
        }
        self.notify_changed();
        changed
    }

    pub fn model_offer(&self) -> Option<ModelOffer> {
        ModelChoice::offer(&self.settings.provider, self.chatgpt_sign_in, |acc| {
            self.key_is_saved(acc)
        })
    }

    pub fn missing_key_message(&self) -> Option<String> {
        let p = provider_named(&self.settings.provider);
        let acc = p.key_account?;
        (!self.key_is_saved(acc)).then(|| format!("{} needs a key. Paste it in Settings > Models.", p.name))
    }

    pub fn effective_mode(&self) -> Mode {
        effective_mode(
            self.forced_mode.unwrap_or(self.settings.mode),
            &self.settings.provider,
            self.settings.drive_consent,
        )
    }

    pub fn provider_spec(&self) -> String {
        provider_spec(&self.settings.provider, &self.settings.model)
    }

    pub fn voice_kept_local(&self) -> bool {
        self.settings.voice_local || !self.settings.speech_model.is_empty()
    }

    pub fn voice_stays_local(&self) -> bool {
        self.brain_reports_voice_local == Some(true)
    }

    pub fn brain_arguments(&self) -> Vec<String> {
        voice_serve_arguments(
            self.settings.voice_local,
            &self.settings.voice_language,
            &self.settings.speech_model,
        )
    }

    pub fn settings_change(&self) -> SettingsChange {
        settings_change(self.brain_running, self.status == ConnectionStatus::Connected)
    }

    // ------------------------------------------------------------------ Live Disclosure & Consent

    pub fn brain_base_url(&self, vendor: &str) -> Option<String> {
        Disclosure::base_url(vendor, &self.process_env, self.brain_config_text.as_deref())
    }

    pub fn local_base_url(&self) -> Option<String> {
        self.brain_base_url("ollama")
    }

    pub fn decider_spec(&self) -> Option<String> {
        if let Some(ref reported) = self.brain_reports_decider {
            return Some(reported.clone());
        }
        Disclosure::decider_spec(&self.process_env, self.brain_config_text.as_deref())
    }

    pub fn recipients(&self, include_live: bool) -> Vec<String> {
        let live_spec = include_live.then(|| LiveProviders::for_app(Some(&self.settings.live_provider)));
        Disclosure::recipients(
            &self.settings.provider,
            Some(&self.settings.model),
            live_spec.as_deref(),
            self.key_is_saved("OPENAI_API_KEY"),
            self.local_base_url().as_deref(),
            self.voice_stays_local(),
            self.decider_spec().as_deref(),
            &self.brain_reports_specs,
            |v| self.brain_base_url(v),
        )
    }

    pub fn shown_recipients(&self) -> Vec<String> {
        self.recipients(self.live || self.wants_live)
    }

    pub fn disclosure_accepted(&self) -> bool {
        self.consent.covers(&self.shown_recipients())
    }

    pub fn accept_disclosure(&mut self) {
        let recs = self.shown_recipients();
        self.consent.accept(&recs);
        self.settings.disclosure_recipients = self.consent.stored();
        self.needs_disclosure = false;
        let _ = self.save_settings();
        self.notify_changed();
    }

    pub fn disclosure_text(&self) -> String {
        Disclosure::first_run(
            &self.shown_recipients(),
            self.voice_stays_local(),
            self.settings.companion.memory_enabled,
        )
    }

    pub fn disclosure_new_line(&self) -> Option<String> {
        self.consent
            .accepted()
            .and_then(|_| Disclosure::new_recipients_line(&self.consent.unaccepted(&self.shown_recipients())))
    }

    pub fn shared_app(&self) -> Option<&str> {
        (!self.settings.private_app.is_empty()).then_some(self.settings.private_app.as_str())
    }

    pub fn menu_bar_activity(&self) -> MenuBarActivity {
        MenuBarActivity {
            label: if self.status == ConnectionStatus::Connected {
                self.label
            } else {
                BuddyState::Idle
            },
            microphone_open: self.listening || self.live,
        }
    }

    pub fn menu_bar_title(&self) -> String {
        Disclosure::menu_bar_title(
            self.settings.capture_mode,
            self.shared_app(),
            &self.recipients(self.live),
            self.menu_bar_activity().is_active(),
        )
    }

    pub fn sending_text(&self) -> String {
        Disclosure::indicator(
            self.settings.capture_mode,
            self.shared_app(),
            &self.recipients(self.live),
            self.menu_bar_activity().is_active(),
            self.voice_stays_local(),
        )
    }

    pub fn external_brain_note(&self) -> String {
        let key_saved = provider_named(&self.settings.provider)
            .key_account
            .is_some_and(|acc| self.key_is_saved(acc));
        external_brain_note(&self.settings.brain_url, &self.settings.provider, key_saved)
    }

    // ------------------------------------------------------------------ Brain lifecycle & Owner Token

    /// Prepare child-process environment & fresh CSPRNG owner token for spawning
    /// the owned brain. Keys are read directly from [`CredentialStore`] and
    /// placed ONLY in the returned child env map (never persisted or logged).
    pub fn prepare_brain_launch(&mut self, base_env: &BTreeMap<String, String>) -> Result<BrainLaunchPlan, String> {
        if !session_url_valid(&self.settings.brain_url) {
            return Err("Enter a valid ws:// or wss:// address in Settings > Brain.".into());
        }
        if local_endpoint(&self.settings.brain_url).is_none() {
            return Err("Freefall only starts a brain on a loopback address.".into());
        }
        let token = owner::random_hex()?;
        let accounts: Vec<&str> = if self.first_look {
            Vec::new()
        } else {
            brain_key_accounts(
                &self.settings.provider,
                &LiveProviders::for_app(Some(&self.settings.live_provider)),
            )
        };
        let keys = self.creds.keys_for(&accounts);
        let fp = keys_fingerprint(&keys);
        let child_env = child_brain_env(base_env, &keys, Some(&token));
        let spec = if self.first_look {
            provider_spec("Demo", "")
        } else {
            self.provider_spec()
        };
        let voice_args = self.brain_arguments();

        self.owner_token = Some(token.clone());
        self.brain_keys_fingerprint = Some(fp);
        self.brain_running = true;
        self.notify_changed();

        Ok(BrainLaunchPlan {
            provider_spec: spec,
            voice_args,
            child_env,
            owner_token: token,
            keys_fingerprint: fp,
        })
    }

    pub fn stop_owned_brain(&mut self) {
        self.brain_running = false;
        self.owner_token = None;
        self.brain_keys_fingerprint = None;
        self.brain_session = None;
        self.status = ConnectionStatus::Off;
        self.notify_changed();
    }

    pub fn has_owner_token(&self) -> bool {
        self.owner_token.is_some()
    }

    /// Generate `(nonce, app_owner_proof)` for `session.create` when talking to
    /// an owned brain.
    pub fn client_owner_handshake(&self) -> Result<Option<(String, String)>, String> {
        let Some(ref token) = self.owner_token else {
            return Ok(None);
        };
        let nonce = owner::random_hex()?;
        let proof = owner::proof(token, Role::App, &nonce);
        Ok(Some((nonce, proof)))
    }

    /// Verify `session.created` owner proof (constant-time) and disclosure consent
    /// before unlocking the session and flushing queued `pending_text` requests.
    #[allow(clippy::too_many_arguments)]
    pub fn on_session_created(
        &mut self,
        session_id: String,
        provider: Option<String>,
        decider: Option<String>,
        stt: Option<String>,
        voice_local: Option<bool>,
        sent_nonce: Option<&str>,
        brain_owner_proof: Option<&str>,
    ) -> SessionCreatedOutcome {
        if let Some(ref token) = self.owner_token {
            let valid = match (sent_nonce, brain_owner_proof) {
                (Some(nonce), Some(got)) => {
                    let expected = owner::proof(token, Role::Brain, nonce);
                    owner::matches(&expected, got)
                }
                _ => false,
            };
            if !valid {
                self.status = ConnectionStatus::Unreachable("Brain failed owner-proof verification.".into());
                self.notify_changed();
                return SessionCreatedOutcome::OwnerProofFailed(
                    "The program on the brain port did not prove our owner token; session refused.".into(),
                );
            }
        }

        self.brain_session = Some(session_id);
        self.brain_reports_voice_local = voice_local;
        self.brain_reports_decider = decider.clone();
        let reports_jobs = provider.is_some() || decider.is_some();
        let effective_stt = if voice_local == Some(true) {
            None
        } else {
            stt.or_else(|| reports_jobs.then(|| Disclosure::UNKNOWN_SPEECH_SPEC.to_string()))
        };
        self.brain_reports_specs = [provider, decider, effective_stt].into_iter().flatten().collect();

        if !self.disclosure_accepted() && !self.first_look {
            let unaccepted = self.consent.unaccepted(&self.shown_recipients());
            self.status = ConnectionStatus::Off;
            self.needs_disclosure = true;
            self.live = false;
            self.notify_changed();
            return SessionCreatedOutcome::NeedsDisclosure(unaccepted);
        }

        self.status = ConnectionStatus::Connected;
        self.remembered_task_ids.clear();
        let memory_context = if self.first_look {
            String::new()
        } else {
            self.memory_context()
        };
        let queued_requests = std::mem::take(&mut self.pending_text);
        self.notify_changed();
        SessionCreatedOutcome::Ready {
            memory_context,
            queued_requests,
        }
    }

    // ------------------------------------------------------------------ Requests, Tasks & Memory

    pub fn memory_context(&self) -> String {
        if self.settings.companion.memory_enabled {
            self.memory.context()
        } else {
            String::new()
        }
    }

    pub fn clear_memory(&mut self) -> Result<(), String> {
        self.memory.clear()?;
        self.notify_changed();
        Ok(())
    }

    /// Submit a typed request (`AppState.ask`), checking readiness first and
    /// queuing into `pending_text` while connecting or awaiting disclosure.
    pub fn ask(&mut self, text: &str, replay: bool, permissions: &Permissions) -> AskOutcome {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return AskOutcome::Empty;
        }
        if !self.quiet_sessions
            && let Some(problem) = InputReadiness::blocking(permissions, InputKind::Typed)
        {
            return AskOutcome::Blocked(problem);
        }
        let req = PendingText::new(trimmed, replay);
        self.draft.clear();
        if self.status == ConnectionStatus::Connected && self.disclosure_accepted() {
            self.notify_changed();
            AskOutcome::SendNow(req)
        } else {
            self.pending_text.push(req);
            self.notify_changed();
            AskOutcome::QueuedAndConnect
        }
    }

    pub fn fail_pending(&mut self, why: &str) {
        self.pending_text.clear();
        if matches!(self.demo, DemoState::Running) {
            self.demo = DemoState::Failed(why.to_string());
            self.forced_mode = None;
        }
        self.notify_changed();
    }

    pub fn current_task(&self) -> Option<&TaskRecord> {
        self.tasks.iter().find(|t| t.state == "active")
    }

    pub fn recent_tasks(&self) -> Vec<&TaskRecord> {
        self.tasks.iter().filter(|t| t.state != "active").take(3).collect()
    }

    pub fn on_task_updated(&mut self, update: &TaskUpdateInput, now_epoch_s: f64) {
        let mode_str = self.effective_mode().as_str().to_string();
        TaskBook::update(
            update,
            self.brain_session.as_deref(),
            &mode_str,
            &mut self.tasks,
            now_epoch_s,
        );
        if MemoryPolicy::remembers(
            update,
            self.settings.companion.memory_enabled,
            self.forced_mode.is_some(),
        ) && self.remembered_task_ids.insert(update.task_id.clone())
        {
            self.memory.record(&update.title, now_epoch_s);
        }
        let _ = self.history_store.save(&self.tasks, self.brain_session.as_deref());
        self.notify_changed();
    }

    pub fn on_command_done(
        &mut self,
        cmd_id: impl Into<String>,
        line: impl Into<String>,
        ok: bool,
        via: impl Into<String>,
        waited_ms: Option<f64>,
    ) {
        let mut step = Step::new(cmd_id, line, ok, via);
        step.waited_ms = waited_ms;
        TaskBook::record_step(step, self.brain_session.as_deref(), &mut self.tasks);
        self.notify_changed();
    }

    pub fn on_clock_report(&mut self, report: &ClockReportInput) -> bool {
        let matched = TaskBook::apply_clock(report, self.brain_session.as_deref(), &mut self.tasks);
        if matched {
            let _ = self.history_store.save(&self.tasks, self.brain_session.as_deref());
            self.notify_changed();
        }
        matched
    }

    // ------------------------------------------------------------------ Readiness & Diagnostics

    pub fn model_key_status(&self) -> &'static str {
        match provider_named(&self.settings.provider).key_account {
            Some(acc) if self.key_is_saved(acc) => "saved",
            Some(_) => "missing",
            None => "not-needed",
        }
    }

    /// Write `%LOCALAPPDATA%\Freefall\readiness.json` (schema v1).
    pub fn record_readiness(
        &self,
        app_path: &str,
        permissions: Permissions,
        now_epoch_s: f64,
    ) -> Result<ReadinessStatus, String> {
        let status = ReadinessStatus::new(
            now_epoch_s,
            app_path,
            permissions,
            &self.settings.provider,
            self.model_key_status(),
            self.shortcut_note.clone(),
        );
        status.write_to(&self.readiness_path)?;
        Ok(status)
    }

    /// Generate a redacted diagnostic report scrubbing EVERY saved credential
    /// across all stored accounts plus URL creds, 13 secret patterns, emails,
    /// home directory paths, quoted strings, and task titles.
    pub fn diagnostic_report(
        &self,
        app_version: &str,
        os_version: &str,
        machine_model: &str,
        permissions: Permissions,
        log_path: Option<&Path>,
        home: &str,
    ) -> String {
        let now = now_epoch_secs();
        let brain_state = match &self.status {
            ConnectionStatus::Off => "off".to_string(),
            ConnectionStatus::Connecting => "connecting".to_string(),
            ConnectionStatus::Connected => "connected".to_string(),
            ConnectionStatus::Unreachable(why) => format!("unreachable ({why})"),
        };
        let last_task = self.tasks.first().map(|t| LastTaskSummary {
            state: t.state.clone(),
            mode: t.mode.clone(),
            steps: t.steps.len(),
            seconds: t.duration(now),
        });
        let facts = ReportFacts {
            app_version: app_version.to_string(),
            os_version: os_version.to_string(),
            machine_model: machine_model.to_string(),
            mode: self.settings.mode.as_str().to_string(),
            capture_mode: self.settings.capture_mode.as_str().to_string(),
            provider: self.settings.provider.clone(),
            model: self.settings.model.clone(),
            model_key: self.model_key_status().to_string(),
            brain: format!("{brain_state} at {}", self.settings.brain_url),
            permissions,
            last_task,
            last_problem: self.answer_is_problem.then(|| self.answer.clone()).flatten(),
        };
        let logs = log_path
            .map(|p| BrainLogs::collect_for_report(p, MAX_LOG_BYTES))
            .unwrap_or_default();

        // Read every saved key solely to scrub them from the report.
        let accounts = every_key_account(&self.creds.accounts());
        let account_refs: Vec<&str> = accounts.iter().map(String::as_str).collect();
        let secret_map = self.creds.keys_for(&account_refs);
        let secret_refs: Vec<&str> = secret_map.values().map(String::as_str).collect();

        DiagnosticReport::text(&facts, &logs, &secret_refs, home)
    }
}
